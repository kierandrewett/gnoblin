//! Session entry point: the role this process plays.
//!
//! Design/rust-compositor.md, "Process model": one executable, four roles, and a
//! guardian that starts and supervises the others. `gnoblin` is that executable. It
//! parses the command line, dispatches to exactly one role, and owns no policy of its own: a
//! role that needs work done names the crate that does it, which is why this file is
//! dispatch and nothing else.
//!
//! | role                  | what this build does                                                                     |
//! | --------------------- | ---------------------------------------------------------------------------------------- |
//! | none (the guardian)   | supervises the session: starts, restarts and stops every child                           |
//! | `--role compositor`   | runs the compositor in the foreground, with its plugin host thread                       |
//! | `--role services`     | runs the D-Bus agents: polkit, the keyring and slots                                    |
//! | `--role check`        | the dry run of one plugin module (`--check-plugin PATH`, from `gnoblinctl plugin check`) |
//!
//! The compositor and check roles are not in this executable. They are `libgnoblin-core.so.1`'s `gnoblin_main`: the
//! launcher links the library through a stub, forwards
//! the command line and exits with the library's code.
//!
//! # Which plugins
//!
//! The compositor's plugin host reads them from the session's configuration (every bundled plugin unless its block switches it
//! off, then every plugin with a block) and applies an edit of the file live. The configuration is
//! `$XDG_CONFIG_HOME/gnoblin/config.kdl`, or the file `gnoblin --config FILE` names: the guardian makes it absolute against the
//! working directory, reads its own settings from it, and sets [`gnoblin_config::CONFIG_VARIABLE`] to it in the environment every
//! child inherits, so the compositor, its plugin host, the services and the session's IPC all read and watch that one file. A
//! file that is not there is a configuration not written yet, as a missing `config.kdl` is.
//!
//! The guardian is the default because that is the process a session manager starts: it is
//! the one that lives for the login, and every other role is a child of it.
//!
//! # Why the guardian's supervisor is in `gnoblin-session`
//!
//! `gnoblin-session` holds the guardian's policy as a pure state machine — a plan of
//! children, events in, effects out — and its `supervisor` module performs those effects.
//! The split is deliberate: the policy is replayable and tested without a process, and the
//! one module that spawns, signals and reads descriptors is named as such. This binary
//! calls it, because the process that starts the other processes is the one that names
//! them.
//!
//! # Failure modes first
//!
//! 1. **The compositor's failure is reported as success, or as a crash.** A refused
//!    start is exit 1 with the reason; the compositor's own loop failure is exit 1
//!    too, because the session is over either way and the message says which:
//!    `tests/roles.rs::the_compositor_reports_a_refused_start`.
//! 2. **A flag nobody documented appears in `--help`.** The test that walks the help checks every flag it shows against the
//!    list this build has: `tests/roles.rs::the_help_documents_only_the_flags_this_build_has`.
//! 3. **`--version` prints a partial version.** It prints the full triple the IPC
//!    serves and the build it came from:
//!    `tests/roles.rs::the_version_is_the_full_gnoblin_version`.
//! 4. **A session's `--config` file does not reach every process.** The session runs the plugins the file names, applies its
//!    edits live, resolves its includes beside it and reports it to `gnoblinctl`: `tests/config_file.rs`.
//! 5. **A role name is accepted and silently ignored.** An unknown role is a command
//!    line error (exit 2) naming the roles this build has:
//!    `tests/roles.rs::an_unknown_role_is_a_command_line_error`.

mod core_link;
mod role;

use std::process::ExitCode;

gnoblin_log::logger!(log = "gnoblin");

fn main() -> ExitCode {
    // The program name is `gnoblin` and run() adds it back, so it is skipped here.
    match run(std::env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Exit(code)) => ExitCode::from(code),
    }
}

/// The exit a run ends with, when it is not success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit(pub u8);

/// Parses one command line and runs its role.
///
/// It takes the arguments and returns the exit code instead of calling
/// `std::process::exit`, so the tests exercise the shipped parse and the shipped
/// dispatch rather than a copy of either.
///
/// # Errors
///
/// [`Exit`] with 2 for a command line clap refuses, and with 1 when the compositor
/// cannot start or stops with an error.
pub fn run(arguments: impl IntoIterator<Item = std::ffi::OsString>) -> Result<(), Exit> {
    run_reporting(arguments, |error| {
        // clap writes help and version to standard output and a usage error to standard error.
        let _ = error.print();
    })
}

/// [`run`], with the command line error clap refuses reported through `report` instead of printed, so a test that refuses
/// a command line on purpose reads the message and writes nothing to the log of the run.
fn run_reporting(
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
    report: impl FnOnce(&clap::Error),
) -> Result<(), Exit> {
    let matches = match role::command()
        .try_get_matches_from(std::iter::once(std::ffi::OsString::from("gnoblin")).chain(arguments))
    {
        Ok(matches) => matches,
        Err(error) => {
            report(&error);
            // clap's own exit code says whether it was a usage error (2) or help and version (0).
            return Err(Exit(if error.use_stderr() { 2 } else { 0 }));
        }
    };
    let role = role::from_matches(&matches).map_err(|_| Exit(2))?;
    check_flags(&matches, role)?;
    let config = config_environment(&matches, role)?;
    // The compositor and the plugin install no log here: they are the core library's, the log is one copy per library, and
    // the records of those roles are the library's to write.
    let _log = log_role(&role).map(|process| install_log(process, &config));
    // A compositor or services child of a guardian ends with it, also when the guardian is killed outright. A role run by
    // hand, from a terminal inside a session or a test, is given no pid and ties itself to nothing.
    if let Some(guardian) = role::guardian_pid_from_matches(&matches)
        && let Err(reason) = gnoblin_proto::guardian::tie(guardian)
    {
        eprintln!("gnoblin: the {} role does not start: {reason}", role.name());
        return Err(Exit(1));
    }
    dispatch(role, &matches, &config)
}

/// The flags that belong to one role refused for the others: `--config` is the guardian's, which hands the file to its
/// children, `--check-plugin` is the check role's, which needs it, and `--guardian-pid` is what a guardian starts its
/// compositor and services roles with.
fn check_flags(matches: &clap::ArgMatches, role: role::Role) -> Result<(), Exit> {
    if role != role::Role::Guardian && role::config_from_matches(matches).is_some() {
        eprintln!(
            "gnoblin: `--config` is the session's: the guardian (`gnoblin --config FILE`) hands the file to `--role {}`",
            role.name()
        );
        return Err(Exit(2));
    }
    let check_plugin = role::check_plugin_from_matches(matches).is_some();
    if role == role::Role::Check && !check_plugin {
        eprintln!("gnoblin: `--role check` loads one plugin module: `gnoblinctl plugin check PATH` names it");
        return Err(Exit(2));
    }
    if role != role::Role::Check && check_plugin {
        eprintln!(
            "gnoblin: `--check-plugin` is the check role's, not `--role {}`'s",
            role.name()
        );
        return Err(Exit(2));
    }
    if !matches!(role, role::Role::Compositor | role::Role::Services)
        && role::guardian_pid_from_matches(matches).is_some()
    {
        eprintln!(
            "gnoblin: `--guardian-pid` is what a guardian starts the compositor and services roles with, not `--role {}`",
            role.name()
        );
        return Err(Exit(2));
    }
    Ok(())
}

/// The environment this process locates its configuration in. The guardian's names the file `--config` gives, made absolute
/// against the working directory, or none: `config.kdl` then, whatever an outer session left in the environment. Every other
/// role's is the process's, where a child of the session finds the file its guardian was given
/// ([`gnoblin_config::CONFIG_VARIABLE`]).
fn config_environment(matches: &clap::ArgMatches, role: role::Role) -> Result<gnoblin_config::Environment, Exit> {
    let mut environment = gnoblin_config::Environment::from_env();
    if role != role::Role::Guardian {
        return Ok(environment);
    }
    environment.config = role::config_from_matches(matches)
        .map(|path| {
            std::path::absolute(&path).map_err(|error| {
                eprintln!(
                    "gnoblin: cannot resolve the configuration file `{}`: {error}",
                    path.display()
                );
                Exit(1)
            })
        })
        .transpose()?;
    Ok(environment)
}

/// Installs the log of this process for `process` from the `logging` section of the configuration `config` locates.
fn install_log(process: gnoblin_log::ProcessRole, config: &gnoblin_config::Environment) -> gnoblin_log::init::LogGuard {
    // The configuration is read before the log exists, so a problem with it is reported once
    // the log is installed. The defaults apply meanwhile.
    let (logging, problem) = match gnoblin_config::logging_in(gnoblin_config::Store::from_env().as_ref(), config) {
        Ok(logging) => (logging, None),
        Err(problem) => (gnoblin_config::Logging::default(), Some(problem)),
    };
    let options = log_options(&logging);
    let guard = gnoblin_log::init::init(process, &options);
    if let Some(problem) = problem {
        log::warn!(area = "logging", "{problem}; the default logging is used");
    }
    guard
}

/// The plugin module `--check-plugin` names, made absolute and checked to be there.
fn check_plugin_path(matches: &clap::ArgMatches) -> Result<std::path::PathBuf, Exit> {
    let path = role::check_plugin_from_matches(matches).ok_or(Exit(2))?;
    let absolute = std::path::absolute(&path).map_err(|error| {
        eprintln!(
            "gnoblin: cannot resolve the plugin module `{}`: {error}",
            path.display()
        );
        Exit(1)
    })?;
    if !absolute.is_file() {
        eprintln!("gnoblin: cannot find the plugin module `{}`", path.display());
        return Err(Exit(1));
    }
    Ok(absolute)
}

/// The command line the core's `gnoblin_main` serves for `role`: the program and the role, and for the check role
/// `--check-plugin PATH`.
fn core_arguments(role: role::Role, matches: &clap::ArgMatches) -> Result<Vec<std::ffi::OsString>, Exit> {
    let mut arguments: Vec<std::ffi::OsString> = vec!["gnoblin".into(), "--role".into(), role.name().into()];
    if role == role::Role::Check {
        arguments.push("--check-plugin".into());
        arguments.push(check_plugin_path(matches)?.into_os_string());
    }
    Ok(arguments)
}

/// The exit a code the core returned is.
fn core_exit(code: i32) -> Result<(), Exit> {
    match code {
        0 => Ok(()),
        code => Err(Exit(u8::try_from(code).unwrap_or(1))),
    }
}

/// Runs one role.
fn dispatch(role: role::Role, matches: &clap::ArgMatches, config: &gnoblin_config::Environment) -> Result<(), Exit> {
    match role {
        role::Role::Compositor | role::Role::Check => core_exit(core_link::main(&core_arguments(role, matches)?)),
        role::Role::Guardian => guardian(config),
        role::Role::Services => services(),
    }
}

/// The process role this executable's own log records for `role`, or `None` for the compositor, which the core library logs.
fn log_role(role: &role::Role) -> Option<gnoblin_log::ProcessRole> {
    match role {
        role::Role::Compositor | role::Role::Check => None,
        role::Role::Guardian => Some(gnoblin_log::ProcessRole::Guardian),
        role::Role::Services => Some(gnoblin_log::ProcessRole::Services),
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

/// Runs the guardian: hands the session's configuration file to every child, then runs the session's supervisor until the
/// session ends.
fn guardian(config_environment: &gnoblin_config::Environment) -> Result<(), Exit> {
    let program = std::env::current_exe().map_err(|error| {
        log::error!("cannot find this executable to start its children: {error}");
        Exit(1)
    })?;
    let mut config = gnoblin_session::SupervisorConfig::from_environment(program).map_err(|error| {
        log::error!("{error}");
        Exit(1)
    })?;
    // The file `--config` names is the session's: every child inherits it. Without one, a file an outer session named is not
    // this session's.
    let session = &mut config.rules.environment.session;
    match &config_environment.config {
        Some(file) => session.set(gnoblin_config::CONFIG_VARIABLE, file.display().to_string()),
        None => session.unset(gnoblin_config::CONFIG_VARIABLE),
    };
    // The settings targets are exported into the session every child inherits.
    gnoblin_compat_host::session::export_guardian_environment(session, config_environment);
    match gnoblin_session::run_guardian(config) {
        Ok(0) => Ok(()),
        Ok(status) => Err(Exit(status)),
        Err(error) => {
            log::error!("{error}");
            Err(Exit(1))
        }
    }
}

/// Runs the services role: the D-Bus agents, until the session ends.
fn services() -> Result<(), Exit> {
    let linked = gnoblin_compat_host::services::linked_agents_from_environment();
    // The guardian stops a role by signalling its process group, so a role does not install a handler: the kernel's default action
    // ends it, and the connection it held closes with it. Nothing asks this stop, which is why it is only a descriptor to wait on.
    let stop = gnoblin_services_role::Stop::new().map_err(|error| {
        log::error!("the services role cannot make its stop descriptor: {error}");
        Exit(1)
    })?;
    match gnoblin_services_role::Role::from_environment().run(&stop, linked) {
        Ok(()) => Ok(()),
        Err(error) => {
            log::error!("{error}");
            Err(Exit(1))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Exit, run_reporting};

    /// Runs one command line the way `run` does and returns its exit and what clap said, which is not printed.
    fn refused(arguments: &[&str]) -> (Exit, String) {
        let mut said = String::new();
        let exit = run_reporting(arguments.iter().map(std::ffi::OsString::from), |error| {
            said = error.render().to_string();
        })
        .expect_err("the command line is refused");
        (exit, said)
    }

    #[test]
    fn the_guardian_is_the_default_role() {
        // No flag means the guardian: that is the process a session manager starts, so the
        // default is the session rather than a usage error. The dispatch is checked through
        // the role the command line names, because running the guardian would run a session.
        let matches = super::role::command()
            .try_get_matches_from(["gnoblin"])
            .expect("no flag is fine");
        assert_eq!(super::role::from_matches(&matches), Ok(super::role::Role::Guardian));
    }

    #[test]
    fn an_unknown_role_is_a_command_line_error() {
        let (exit, said) = refused(&["--role", "compositorr"]);
        assert_eq!(exit, Exit(2));
        assert!(
            said.contains("invalid value 'compositorr' for '--role <ROLE>'"),
            "{said}"
        );
    }

    #[test]
    fn the_help_is_not_an_error() {
        let (exit, said) = refused(&["--help"]);
        assert_eq!(exit, Exit(0));
        assert!(said.contains("Usage: gnoblin"), "{said}");
    }

    #[test]
    fn the_version_is_printed_and_not_run_as_a_role() {
        let (exit, said) = refused(&["--version"]);
        assert_eq!(exit, Exit(0));
        assert!(said.starts_with("gnoblin "), "{said}");
    }

    #[test]
    fn a_flag_this_build_does_not_have_is_refused() {
        let (exit, said) = refused(&["--daemon"]);
        assert_eq!(exit, Exit(2));
        assert!(said.contains("unexpected argument '--daemon'"), "{said}");
    }
}
