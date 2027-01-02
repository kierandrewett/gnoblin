//! The compositor and check roles, served from the library: what `gnoblin_main` runs.
//!
//! The `gnoblin` launcher is a thin program: it parses the command line, runs the guardian and the services itself, and hands
//! `--role compositor` or `--role check` to the core, which links the compositor, the compat adapters and the plugin host. The
//! compositor role reads the logging configuration and installs the log of the compositor process (the log is a per-library
//! singleton, so the copy that logs the compositor's records must be installed by the library that holds them), builds the
//! [`SessionConfig`] from the environment and the documents, adds the plugin host thread, and runs the session until it ends. A
//! `SIGTERM`, `SIGINT` or `SIGHUP` ends it through the same stop ([`stop_on_signals`]). The
//! plugin host loads the plugins the session's configuration enables ([`crate::native_plugin`]): the file the guardian was given
//! (`gnoblin --config FILE`, inherited as `GNOBLIN_CONFIG`), else `config.kdl`.
//!
//! The command line is the launcher's, forwarded as it was parsed: the program name and `--role compositor`, or `--role check`
//! with `--check-plugin PATH`. Nothing else is accepted, so the two parsers cannot disagree about a flag.

use std::ffi::OsString;
use std::path::PathBuf;

use gnoblin_compositor::{
    Backend, Compositor, LOGOUT_EXIT_CODE, LogConsole, Logging, Privileged, SessionConfig, SessionEnd, StopHandle,
    guardian_from_environment, logging_from_environment, open_log_file,
};
use gnoblin_log::ProcessRole;
use gnoblin_log::init::{Console, LogOptions, LogSettings, init};

use crate::{log, native_plugin};

/// The exit code of a command line the core does not serve, as the launcher's own usage errors.
pub const EXIT_USAGE: i32 = 2;

/// The exit code of a session that could not start or whose loop failed.
pub const EXIT_FAILED: i32 = 1;

/// The module the dry run loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginModule {
    /// The module file.
    pub path: PathBuf,
}

/// What the launcher asked the core to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoreRequest {
    /// The compositor, with the plugin host in its process.
    Compositor,
    /// The dry run of one plugin module over a tree with nothing in it (`check_role`).
    Check(PluginModule),
}

/// The role the command line names, before its plugin is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoreRole {
    Compositor,
    Check,
}

/// Reads the command line the launcher forwards: `<program> --role compositor` or `<program> --role check --check-plugin PATH`.
///
/// # Errors
///
/// The text to print: a role this core does not serve, a flag it does not know, a positional argument, a check role without
/// exactly one plugin, or a plugin given to the compositor role.
pub fn parse(args: &[OsString]) -> Result<CoreRequest, String> {
    let mut words = args.iter().skip(1);
    let mut role = None;
    let mut check_plugin = None;
    while let Some(word) = words.next() {
        let text = word.to_string_lossy();
        if text == "--role" {
            let name = words.next().map(|name| name.to_string_lossy().into_owned());
            role = Some(match name.as_deref() {
                Some("compositor") => CoreRole::Compositor,
                Some("check") => CoreRole::Check,
                other => {
                    return Err(format!(
                        "the core serves `--role compositor` and `--role check`, not `--role {}`",
                        other.unwrap_or_default()
                    ));
                }
            });
        } else if text == "--check-plugin" {
            let Some(path) = words.next() else {
                return Err("`--check-plugin` needs the plugin module's path".to_owned());
            };
            if check_plugin.replace(PathBuf::from(path)).is_some() {
                return Err("`--role check` loads one plugin: `--check-plugin` was given twice".to_owned());
            }
        } else if text.starts_with('-') && text.len() > 1 {
            return Err(format!("the core does not know the flag `{text}`"));
        } else {
            return Err(format!("the core takes no positional argument: `{text}`"));
        }
    }
    match (role, check_plugin) {
        (None, _) => Err("the core serves `--role compositor` and `--role check`; no role was named".to_owned()),
        (Some(CoreRole::Compositor), None) => Ok(CoreRequest::Compositor),
        (Some(CoreRole::Compositor), Some(_)) => {
            Err("`--check-plugin` is the check role's, not the compositor's".to_owned())
        }
        (Some(CoreRole::Check), Some(path)) => Ok(CoreRequest::Check(PluginModule { path })),
        (Some(CoreRole::Check), None) => {
            Err("`--role check` loads one plugin: give it as `--check-plugin PATH`".to_owned())
        }
    }
}

/// Serves the request and returns the process's exit code. Runs on the calling thread until the session ends.
pub fn run(args: &[OsString]) -> i32 {
    let request = match parse(args) {
        Ok(request) => request,
        Err(message) => {
            // The log is not installed yet, and a usage error is for the person at the terminal.
            eprintln!("gnoblin: {message}");
            return EXIT_USAGE;
        }
    };
    match request {
        CoreRequest::Compositor => {
            // Before the plugins start: their pictures are mappings of their own, so freeing one returns its memory.
            crate::heap::tune();
            // The configuration is read before the log exists, so a problem with it is reported once the log is installed.
            // The defaults apply meanwhile. A dry run keeps its own quiet log (`check_role`) and never writes the session's
            // file.
            let (logging, problem) = match logging_from_environment() {
                Ok(logging) => (logging, None),
                Err(problem) => (Logging::default(), Some(problem)),
            };
            let options = log_options(&logging);
            let _log = init(ProcessRole::Compositor, &options);
            if let Some(problem) = problem {
                log::warn!(area = "logging", "{problem}; the default logging is used");
            }
            serve()
        }
        CoreRequest::Check(module) => crate::check_role::serve(&module),
    }
}

/// The log settings the `logging` section asks for. An unset field keeps the default the log uses with no configuration.
fn log_settings(logging: &Logging) -> LogSettings {
    let defaults = LogSettings::default();
    LogSettings {
        console: match logging.console {
            None | Some(LogConsole::Auto) => Console::Auto,
            Some(LogConsole::Pretty) => Console::Pretty,
            Some(LogConsole::Off) => Console::Off,
        },
        level: logging.level.clone().unwrap_or(defaults.level),
    }
}

/// The log options for this process: the environment over the `logging` section. When the section keeps the log, the log
/// file receives every record. A file that cannot open is a problem the log reports once it is installed, and console
/// logging still works.
fn log_options(logging: &Logging) -> LogOptions {
    let mut options = LogOptions::from_environment(&log_settings(logging));
    match open_log_file(logging) {
        Ok(Some(sink)) => options.sink = Some(gnoblin_log::record::SinkHandle::new(Box::new(sink))),
        Ok(None) => {}
        Err(problem) => options.problems.push(problem),
    }
    options
}

/// Runs the compositor in the foreground, with the plugin host in its process.
fn serve() -> i32 {
    // A termination signal is a stop like any other, so it is watched before anything the stop has to take down exists.
    let stop = StopHandle::new();
    if let Err(error) = stop_on_signals(stop.clone()) {
        log::error!("the termination signals cannot be watched: {error}");
        return EXIT_FAILED;
    }
    // The guardian keeps one control socket open to this process and sends each privileged child's connection down it,
    // tagged with the role it was made for. A control socket that cannot be adopted is a refusal rather than a session
    // without privileged children: every child the guardian starts after it would talk into a socket nobody reads.
    let guardian = match guardian_from_environment() {
        Ok(guardian) => guardian,
        Err(error) => {
            log::error!("{error}");
            return EXIT_FAILED;
        }
    };
    let mut config = SessionConfig {
        privileged: Privileged::declared(),
        guardian,
        stop: Some(stop),
        ..SessionConfig::default()
    };
    // The compat adapters are served with the session's default mode until a configuration key selects one. An adapter whose
    // support matrix is unusable is a build bug: the session names it and does not start, rather than run without a protocol.
    if let Err(error) = gnoblin_compat_host::session::configure(&mut config, gnoblin_compat_host::Mode::default()) {
        log::error!(adapter = error.adapter(), "{error}");
        return EXIT_FAILED;
    }
    // The accepted document is read once, and every start-up setting comes from it: the cursor, the session tables, the
    // monitors, the X11 session, the renderer and then the backend, which also reads the environment. A refusal of the
    // backend (a value no backend has, a nested session with no host) ends the start with the reason rather than starting
    // headless. The running session keeps what the runtime commits in the same place.
    if let Err(error) = gnoblin_compositor::StartupDocument::from_environment().apply(&mut config) {
        log::error!("{error}");
        return EXIT_FAILED;
    }
    // The power verbs reach the machine's logind only when this session is the machine's own, which the chosen backend says.
    config.power = power_for(&config.backend, gnoblin_services_role::power::system_power_backend);
    // The providers std registers (window management, portal dialogs, the visual settings) are put in the process's slots,
    // which the session takes when it serves. Std itself is opened on the plugin host thread, where its one object model is
    // shared by every plugin.
    config.providers = crate::providers::slots();
    // The plugins' hooks and protocols are registered in the process's table as the plugins ask, and run on the compositor thread.
    config.wayland.hooks = crate::hooks::table();
    config.plugin_host = Some(native_plugin::spec());
    match Compositor::run(config) {
        Ok(SessionEnd::Stopped) => 0,
        // The guardian reads this code as a logout and ends the session rather than restarting it.
        Ok(SessionEnd::LoggedOut) => i32::from(LOGOUT_EXIT_CODE),
        Err(error) => {
            log::error!("{error}");
            EXIT_FAILED
        }
    }
}

/// The power backend a session on `backend` gets: the machine's (`system`) on the hardware backend, and none elsewhere.
///
/// A headless or nested session runs inside a machine that is not its own (a devkit session on a developer's desktop), so
/// the logind that answers `poweroff`, `reboot`, `suspend` and `hibernate` is the host's, and polkit lets its active user
/// use them. With no backend every verb is refused `unavailable`. `system` is only called for the hardware backend.
fn power_for(
    backend: &Backend,
    system: impl FnOnce() -> Box<dyn gnoblin_model::PowerBackend>,
) -> Option<Box<dyn gnoblin_model::PowerBackend>> {
    match backend {
        Backend::Drm => Some(system()),
        Backend::Headless | Backend::Nested(_) => None,
    }
}

/// Turns the first `SIGTERM`, `SIGINT` or `SIGHUP` into a request to stop the session.
///
/// The guardian stops the compositor with `SIGTERM`, and so do a service manager, a parent that dies (the guardian's tie) and a
/// test; a terminal sends `SIGINT` or `SIGHUP`. Each ends the session the way the end of the loop does: the plugins are stopped,
/// and the Wayland, IPC and EIS sockets and the X display's lock and socket are removed. With the default action the process
/// ended where it stood and left all of them behind, and the next session had to take the display's stale lock over.
///
/// The handler only writes to a pipe. The request is made from a thread of its own, through the [`StopHandle`] the session
/// resolves into the loop's own stop, so nothing but the loop's thread takes the session apart. One signal is enough: later
/// ones are taken by the same handler and change nothing, and a stop that hangs is the guardian's to kill.
fn stop_on_signals(stop: StopHandle) -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

    let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    std::thread::Builder::new()
        .name("gnoblin-signals".to_owned())
        .spawn(move || {
            if let Some(signal) = signals.forever().next() {
                let name = signal_hook::low_level::signal_name(signal).unwrap_or("a signal");
                log::info!(signal = name, "stopping on a termination signal");
                stop.request();
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A power backend that fails the test if it is ever asked: it stands for the host's logind.
    #[derive(Debug)]
    struct Host;

    impl gnoblin_model::PowerBackend for Host {
        fn perform(&mut self, verb: gnoblin_model::PowerVerb) -> Result<(), gnoblin_model::PowerError> {
            panic!("{verb:?} reached the host's logind");
        }
    }

    fn host() -> Box<dyn gnoblin_model::PowerBackend> {
        Box::new(Host)
    }

    fn nested() -> Backend {
        Backend::Nested(gnoblin_backend::nested::NestedConfig::new("/run/user/1000/wayland-0"))
    }

    #[test]
    fn only_the_hardware_backend_gets_the_machines_power_backend() {
        assert!(power_for(&Backend::Drm, host).is_some());
    }

    #[test]
    fn a_headless_or_nested_session_asks_the_machine_nothing() {
        for backend in [Backend::Headless, nested()] {
            let power = power_for(&backend, || panic!("the machine's backend was made for {backend:?}"));
            assert!(power.is_none(), "{backend:?} has no power backend");
        }
    }

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_compositor_role_takes_nothing_but_its_name() {
        assert_eq!(
            parse(&args(&["gnoblin", "--role", "compositor"])),
            Ok(CoreRequest::Compositor)
        );
    }

    #[test]
    fn the_check_role_takes_one_plugin_and_refuses_to_run_without_one() {
        assert_eq!(
            parse(&args(&[
                "gnoblin",
                "--role",
                "check",
                "--check-plugin",
                "/x/libplugin.so"
            ])),
            Ok(CoreRequest::Check(PluginModule {
                path: PathBuf::from("/x/libplugin.so")
            }))
        );
        assert!(parse(&args(&["gnoblin", "--role", "check"])).is_err());
    }

    #[test]
    fn another_role_a_flag_a_positional_path_or_a_misplaced_plugin_is_refused() {
        for bad in [
            &["gnoblin", "--role", "services"][..],
            &["gnoblin", "--role", "plugin"][..],
            &["gnoblin", "--role"][..],
            &["gnoblin", "--role", "compositor", "a.so"][..],
            &["gnoblin", "--role", "compositor", "--plugin", "a.so"][..],
            &["gnoblin", "--role", "compositor", "--watch"][..],
            &["gnoblin", "--role", "compositor", "--config", "dev.kdl"][..],
            &["gnoblin", "--role", "compositor", "--check-plugin", "a.so"][..],
            &["gnoblin", "--check-plugin", "a.so"][..],
            &["gnoblin", "--role", "check", "--check-plugin"][..],
            &[
                "gnoblin",
                "--role",
                "check",
                "--check-plugin",
                "a.so",
                "--check-plugin",
                "b.so",
            ][..],
            &["gnoblin", "--role", "check", "--plugin", "a.so"][..],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }
}
