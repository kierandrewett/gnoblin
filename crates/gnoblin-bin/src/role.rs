//! The roles this executable has, and its command line.
//!
//! The executable has all its roles in one binary. The command line:
//!
//! ```text
//! gnoblin [--config FILE]
//! ```
//!
//! The plugins a session runs are the ones its configuration enables (every bundled plugin unless its block says `false`, and
//! every plugin with a block of its own). The configuration is `$XDG_CONFIG_HOME/gnoblin/config.kdl`, or the file `--config` names
//! for this session: a developer's `dev.kdl` that includes the user's `config.kdl` and adds `myplugin { path "..."; watch true }`.
//!
//! `--role` is what the guardian starts its children with, `--guardian-pid PID` is the guardian's pid it adds for the
//! compositor and services roles to tie their lives to ([`gnoblin_proto::guardian`]), and `--check-plugin PATH` is the
//! file the `check` role loads (`gnoblinctl plugin check PATH` runs it). All three are hidden from `--help`: a role is a
//! word a supervisor passes, not a configuration surface, and every other knob belongs to the configuration a role reads.
//!
//! A role name this build does not have is a command line error, the same as any other unknown word: the supervisor's exit 2
//! names the roles that exist.

use std::path::PathBuf;

use clap::{Arg, ArgMatches, Command, value_parser};

/// One role of the process model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The default: session start and end, supervision, environment and recovery.
    Guardian,
    /// Wayland, rendering, input, outputs, the policy core, the object store, the IPC socket and the plugin host thread.
    Compositor,
    /// The D-Bus agents: polkit, GeoClue, prompts, privacy, screen saver, idle.
    Services,
    /// The dry run of one plugin module over a tree with nothing in it, which is what `gnoblinctl plugin check` and
    /// `cargo xtask dist-check` ask for. It prints its verdict and exits; it starts no session.
    Check,
}

impl Role {
    /// Every role, in the order the plan lists them.
    pub const ALL: [Role; 4] = [Role::Guardian, Role::Compositor, Role::Services, Role::Check];

    /// The word the command line uses.
    pub fn name(self) -> &'static str {
        match self {
            Role::Guardian => "guardian",
            Role::Compositor => "compositor",
            Role::Services => "services",
            Role::Check => "check",
        }
    }

    /// The role a command line word names, if it names one.
    pub fn from_name(name: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|role| role.name() == name)
    }
}

/// The text `--help` ends with: where the plugins come from.
const AFTER_HELP: &str = "\
Plugins come from config.kdl (or the --config file): every bundled plugin unless a block switches it off \
(`window-menu false`), then every plugin with a block, in the order the blocks are written. A plugin is found by its block's \
`path`, else in $XDG_CONFIG_HOME/gnoblin/plugins/, the XDG data directories' gnoblin/plugins/, and the bundled plugins beside \
the core. Edits to the file apply live; `gnoblinctl plugin list` shows what runs.";

/// The command line.
///
/// `--version` prints the version the IPC serves. `--role`, `--guardian-pid` and `--check-plugin` are the session's own:
/// hidden from `--help`.
pub fn command() -> Command {
    Command::new("gnoblin")
        .about("Gnoblin session entry point: starts the compositor and its plugins.")
        .version(version_line())
        .after_help(AFTER_HELP)
        .arg(
            Arg::new("config")
                .long("config")
                .value_name("FILE")
                .value_parser(value_parser!(PathBuf))
                .help(
                    "The configuration of this session, in place of $XDG_CONFIG_HOME/gnoblin/config.kdl. Relative to the \
                     working directory; its includes are relative to its own directory. A file that is not there is a \
                     configuration not written yet.",
                ),
        )
        .arg(
            Arg::new("role")
                .long("role")
                .value_name("ROLE")
                .hide(true)
                .default_value("guardian")
                .value_parser(Role::ALL.map(Role::name))
                .help("The role this process plays; the session starts its children with it."),
        )
        .arg(
            Arg::new("guardian-pid")
                .long(gnoblin_proto::guardian::ARGUMENT.trim_start_matches('-'))
                .value_name("PID")
                .hide(true)
                .value_parser(value_parser!(u32).range(1..))
                .help("The pid of the guardian that started this role, which the role ends with."),
        )
        .arg(
            Arg::new("check-plugin")
                .long("check-plugin")
                .value_name("PATH")
                .hide(true)
                .value_parser(value_parser!(PathBuf))
                .help("The plugin module `--role check` loads (`gnoblinctl plugin check PATH`)."),
        )
}

/// The configuration file `--config` names, as given.
pub fn config_from_matches(matches: &ArgMatches) -> Option<PathBuf> {
    matches.get_one::<PathBuf>("config").cloned()
}

/// The plugin module `--check-plugin` names, as given.
pub fn check_plugin_from_matches(matches: &ArgMatches) -> Option<PathBuf> {
    matches.get_one::<PathBuf>("check-plugin").cloned()
}

/// The guardian's pid `--guardian-pid` names: the compositor or services role a guardian started.
pub fn guardian_pid_from_matches(matches: &ArgMatches) -> Option<u32> {
    matches.get_one::<u32>("guardian-pid").copied()
}

/// The version `--version` prints.
///
/// The triple is the IPC version, which the plan makes exactly the Gnoblin version;
/// the build's own package version follows it, so a candidate (`0.2.0-alpha.N`) and
/// the release it becomes are told apart in a bug report without either hiding the
/// numbers a client compares.
///
/// It is built once and kept: clap wants a value that outlives the command, and a
/// leaked string per `command()` call would be a leak in a process that builds the
/// command line once.
fn version_line() -> &'static str {
    static VERSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
        format!("{major}.{minor}.{patch} (build {})", env!("CARGO_PKG_VERSION"))
    });
    VERSION.as_str()
}

/// The role the command line asked for.
///
/// # Errors
///
/// The word clap accepted that no [`Role`] answers to. The value parser is built from
/// [`Role::ALL`], so this cannot happen for a command line clap accepted; it is
/// reported rather than unwrapped because a role this build does not have must be a
/// command line error, not a panic.
pub fn from_matches(matches: &ArgMatches) -> Result<Role, String> {
    let name = matches
        .get_one::<String>("role")
        .map(String::as_str)
        .unwrap_or("guardian");
    Role::from_name(name).ok_or_else(|| format!("`{name}` is not a role"))
}

#[cfg(test)]
mod tests {
    use super::{
        Role, check_plugin_from_matches, command, config_from_matches, from_matches, guardian_pid_from_matches,
        version_line,
    };

    #[test]
    fn every_role_round_trips_through_its_name() {
        for role in Role::ALL {
            assert_eq!(Role::from_name(role.name()), Some(role));
        }
        assert_eq!(Role::from_name("compositorr"), None);
        assert_eq!(
            Role::from_name("plugin"),
            None,
            "no plugin runs in a process of its own"
        );
    }

    #[test]
    fn the_command_line_defaults_to_the_guardian_with_no_config_file() {
        let matches = command().try_get_matches_from(["gnoblin"]).expect("no flag is fine");
        assert_eq!(from_matches(&matches), Ok(Role::Guardian));
        assert_eq!(config_from_matches(&matches), None);
    }

    #[test]
    fn the_command_line_reaches_every_role() {
        for role in Role::ALL {
            let matches = command()
                .try_get_matches_from(["gnoblin", "--role", role.name()])
                .expect("the role is one this build has");
            assert_eq!(from_matches(&matches), Ok(role));
        }
    }

    #[test]
    fn the_config_flag_names_the_file_as_given() {
        let matches = command()
            .try_get_matches_from(["gnoblin", "--config", "dev.kdl"])
            .expect("the flag is accepted");
        assert_eq!(config_from_matches(&matches), Some(std::path::PathBuf::from("dev.kdl")));
    }

    #[test]
    fn the_check_role_takes_its_plugin_through_its_own_flag() {
        let matches = command()
            .try_get_matches_from(["gnoblin", "--role", "check", "--check-plugin", "./liba.so"])
            .expect("the flag is accepted");
        assert_eq!(
            check_plugin_from_matches(&matches),
            Some(std::path::PathBuf::from("./liba.so"))
        );
    }

    #[test]
    fn a_guardian_names_its_pid_with_the_argument_it_starts_its_children_with() {
        let matches = command()
            .try_get_matches_from([
                "gnoblin",
                "--role",
                "compositor",
                gnoblin_proto::guardian::ARGUMENT,
                "4242",
            ])
            .expect("the argument is accepted");
        assert_eq!(guardian_pid_from_matches(&matches), Some(4242));
        let by_hand = command()
            .try_get_matches_from(["gnoblin", "--role", "compositor"])
            .expect("a role run by hand");
        assert_eq!(
            guardian_pid_from_matches(&by_hand),
            None,
            "a role run by hand is tied to nothing"
        );
        for words in [
            &["gnoblin", "--guardian-pid"][..],
            &["gnoblin", "--guardian-pid", "0"][..],
            &["gnoblin", "--guardian-pid", "x"][..],
        ] {
            assert!(command().try_get_matches_from(words).is_err(), "{words:?} is refused");
        }
    }

    #[test]
    fn a_positional_path_the_removed_flags_and_a_second_config_are_usage_errors() {
        for words in [
            &["gnoblin", "./x.so"][..],
            &["gnoblin", "--plugin", "./x.so"][..],
            &["gnoblin", "--watch"][..],
            &["gnoblin", "--isolate"][..],
            &["gnoblin", "--list-plugins"][..],
            &["gnoblin", "--role", "plugin"][..],
            &["gnoblin", "--config"][..],
            &["gnoblin", "--config", "a.kdl", "--config", "b.kdl"][..],
        ] {
            let error = command().try_get_matches_from(words).expect_err("refused");
            assert!(error.use_stderr(), "a usage error, not help: {error}");
        }
    }

    #[test]
    fn an_unknown_role_names_the_ones_that_exist() {
        let error = command()
            .try_get_matches_from(["gnoblin", "--role", "daemon"])
            .expect_err("no such role");
        let message = error.to_string();
        for role in Role::ALL {
            assert!(message.contains(role.name()), "{message}");
        }
    }

    #[test]
    fn the_version_is_the_triple_and_the_build() {
        let line = version_line();
        let version = gnoblin_compositor::version();
        assert!(line.starts_with(&version.to_string()), "{line}");
        assert!(line.contains(env!("CARGO_PKG_VERSION")), "{line}");
        assert!(line.matches('.').count() >= 2, "a full triple: {line}");
    }

    #[test]
    fn the_guardian_supervises_the_standard_plan() {
        // Built from the real plan, so this is the list a session starts today rather than a
        // description of it. The guardian role itself is `gnoblin-session`'s supervisor.
        let plan = gnoblin_session::Plan::standard(false, false, false, Vec::new()).expect("the standard plan");
        let children: Vec<&str> = plan.children().iter().map(|child| child.name.as_str()).collect();
        assert_eq!(children, ["compositor", "services"]);
    }
}
