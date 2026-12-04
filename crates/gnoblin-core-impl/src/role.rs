//! The compositor and check roles, served from the library: what `gnoblin_main` runs.
//!
//! The `gnoblin` launcher is a thin program: it parses the command line, runs the guardian and the services itself, and hands
//! `--role compositor` or `--role check` to the core, which links the compositor, the compat adapters and the plugin host. The
//! compositor role reads the logging configuration and installs the log of the compositor process (the log is a per-library
//! singleton, so the copy that logs the compositor's records must be installed by the library that holds them), builds the
//! [`SessionConfig`] from the environment and the documents, adds the plugin host thread, and runs the session until it ends. The
//! plugin host loads the plugins `config.kdl` enables and the ones the command line adds ([`crate::native_plugin`]).
//!
//! The command line is the launcher's, forwarded as it was parsed: the program name, `--role compositor` or `--role check`, the flag
//! `--watch`, and `--plugin PATH` any number of times. Nothing else is accepted, so the two parsers cannot disagree about a flag.

use std::ffi::OsString;
use std::path::PathBuf;

use gnoblin_compositor::{
    Compositor, LOGOUT_EXIT_CODE, LogConsole, Logging, Privileged, SessionConfig, SessionEnd,
    guardian_from_environment, logging_from_environment, open_log_file,
};
use gnoblin_log::ProcessRole;
use gnoblin_log::init::{Console, LogOptions, LogSettings, init};

use crate::native_plugin::CommandLine;
use crate::{log, native_plugin};

/// The exit code of a command line the core does not serve, as the launcher's own usage errors.
pub const EXIT_USAGE: i32 = 2;

/// The exit code of a session that could not start or whose loop failed.
pub const EXIT_FAILED: i32 = 1;

/// Which role the core serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreRole {
    /// The compositor, with the plugin host in its process.
    Compositor,
    /// The dry run of one plugin module over a tree with nothing in it (`check_role`).
    Check,
}

/// The module the dry run loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginModule {
    /// The module file.
    pub path: PathBuf,
}

/// What the launcher asked the core to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreRequest {
    /// The role.
    pub role: CoreRole,
    /// The plugins the command line adds (`--plugin PATH`, in order) and whether they are watched (`--watch`).
    pub plugins: CommandLine,
}

/// Reads the command line the launcher forwards: `<program> --role compositor|check [--watch] [--plugin PATH]...`.
///
/// # Errors
///
/// The text to print: a role this core does not serve, a flag it does not know, a positional argument, `--watch` with no plugin to
/// apply to, or a check role without exactly one plugin.
pub fn parse(args: &[OsString]) -> Result<CoreRequest, String> {
    let mut words = args.iter().skip(1);
    let mut role = None;
    let mut plugins = CommandLine::default();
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
        } else if text == "--watch" {
            plugins.watch = true;
        } else if text == "--plugin" {
            let Some(path) = words.next() else {
                return Err("`--plugin` needs the plugin module's path".to_owned());
            };
            plugins.plugins.push(PathBuf::from(path));
        } else if text.starts_with('-') && text.len() > 1 {
            return Err(format!("the core does not know the flag `{text}`"));
        } else {
            return Err(format!("the core takes plugins as `--plugin PATH`, not `{text}`"));
        }
    }
    let Some(role) = role else {
        return Err("the core serves `--role compositor` and `--role check`; no role was named".to_owned());
    };
    if plugins.watch && plugins.plugins.is_empty() {
        return Err("`--watch` applies to the plugins named with `--plugin`, and none was given".to_owned());
    }
    if role == CoreRole::Check && plugins.plugins.len() != 1 {
        return Err("`--role check` loads one plugin: give it as `--plugin PATH`".to_owned());
    }
    Ok(CoreRequest { role, plugins })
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
    // The configuration is read before the log exists, so a problem with it is reported once the log is installed. The
    // defaults apply meanwhile. A dry run keeps its own quiet log (`check_role`) and never writes the session's file.
    let _log = (request.role != CoreRole::Check).then(|| {
        let (logging, problem) = match logging_from_environment() {
            Ok(logging) => (logging, None),
            Err(problem) => (Logging::default(), Some(problem)),
        };
        let options = log_options(&logging);
        let guard = init(ProcessRole::Compositor, &options);
        if let Some(problem) = problem {
            log::warn!(area = "logging", "{problem}; the default logging is used");
        }
        guard
    });
    match request.role {
        CoreRole::Compositor => serve(request.plugins),
        CoreRole::Check => crate::check_role::serve(&PluginModule {
            path: request.plugins.plugins[0].clone(),
        }),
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
fn serve(plugins: CommandLine) -> i32 {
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
        power: Some(gnoblin_services_role::power::system_power_backend()),
        ..SessionConfig::default()
    };
    // The privileged socket is the one door a user-declared tool uses to reach screencopy. It lives in the runtime
    // directory and is owner-only, so it is reachable by this user's own processes and nobody else. Sandboxed clients
    // never get it: they connect through their own listener, which carries no privileged role.
    config.wayland.privileged_socket_path = gnoblin_compositor::default_privileged_socket_path();
    // The compat adapters are served with the session's default mode until a configuration key selects one. A failure to
    // build them starts the session without them.
    if let Err(error) = gnoblin_compat_host::session::configure(&mut config, gnoblin_compat_host::Mode::default()) {
        log::warn!("compat adapters not loaded, starting without them: {error:?}");
    }
    // The accepted document is read once, and every start-up setting comes from it: the cursor, the session tables, the
    // monitors, the X11 session, the renderer and then the backend, which also reads the environment. A refusal of the
    // backend (a value no backend has, a nested session with no host) ends the start with the reason rather than starting
    // headless. The running session keeps what the runtime commits in the same place.
    if let Err(error) = gnoblin_compositor::StartupDocument::from_environment().apply(&mut config) {
        log::error!("{error}");
        return EXIT_FAILED;
    }
    // The providers std registers (window management, portal dialogs, the visual settings) are put in the process's slots,
    // which the session takes when it serves. Std itself is opened on the plugin host thread, where its one object model is
    // shared by every plugin.
    config.providers = crate::providers::slots();
    config.plugin_host = Some(native_plugin::spec(plugins));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_compositor_role_with_no_plugin_adds_none() {
        assert_eq!(
            parse(&args(&["gnoblin", "--role", "compositor"])),
            Ok(CoreRequest {
                role: CoreRole::Compositor,
                plugins: CommandLine::default(),
            })
        );
    }

    #[test]
    fn each_plugin_flag_adds_a_plugin_in_order() {
        assert_eq!(
            parse(&args(&[
                "gnoblin",
                "--role",
                "compositor",
                "--watch",
                "--plugin",
                "/x/liba.so",
                "--plugin",
                "/x/libb.so"
            ])),
            Ok(CoreRequest {
                role: CoreRole::Compositor,
                plugins: CommandLine {
                    plugins: vec![PathBuf::from("/x/liba.so"), PathBuf::from("/x/libb.so")],
                    watch: true,
                },
            })
        );
    }

    #[test]
    fn the_check_role_takes_one_plugin_and_refuses_to_run_without_one() {
        assert_eq!(
            parse(&args(&["gnoblin", "--role", "check", "--plugin", "/x/libplugin.so"])),
            Ok(CoreRequest {
                role: CoreRole::Check,
                plugins: CommandLine {
                    plugins: vec![PathBuf::from("/x/libplugin.so")],
                    watch: false,
                },
            })
        );
        assert!(parse(&args(&["gnoblin", "--role", "check"])).is_err());
    }

    #[test]
    fn another_role_a_flag_a_positional_path_or_a_watch_without_a_plugin_is_refused() {
        for bad in [
            &["gnoblin", "--role", "services"][..],
            &["gnoblin", "--role", "plugin"][..],
            &["gnoblin", "--role"][..],
            &["gnoblin", "--role", "compositor", "--isolate"][..],
            &["gnoblin", "--role", "compositor", "a.so"][..],
            &["gnoblin", "--role", "compositor", "--plugin"][..],
            &["gnoblin", "--plugin", "a.so"][..],
            &["gnoblin", "--role", "compositor", "--watch"][..],
            &["gnoblin", "--role", "check", "--plugin", "a.so", "--plugin", "b.so"][..],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }
}
