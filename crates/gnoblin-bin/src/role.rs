//! The roles this executable has, and its command line.
//!
//! The executable has all its roles in one binary. The command line:
//!
//! ```text
//! gnoblin [--plugin PATH]... [--watch]
//! ```
//!
//! The plugins a session runs are the ones `config.kdl` enables (every bundled plugin unless its block says `false`, and every
//! plugin with a block of its own); `--plugin PATH` adds a plugin file after them, for a developer who runs a build without writing
//! a block, and `--watch` reloads those when they are rebuilt. `--role` is what the guardian starts its children with. A role is a
//! word a supervisor passes, not a configuration surface, and every other knob belongs to the configuration a role reads.
//!
//! A role name this build does not have is a command line error, the same as any other unknown word: the supervisor's exit 2
//! names the roles that exist.

use std::path::PathBuf;

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};

/// One role of the process model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The default: session start and end, supervision, environment and recovery.
    Guardian,
    /// Wayland, rendering, input, outputs, the policy core, the object store, the IPC socket and the plugin host thread.
    Compositor,
    /// The D-Bus agents: polkit, GeoClue, prompts, privacy, screen saver, idle.
    Services,
    /// The dry run of one plugin module over a tree with nothing in it, which is what `cargo xtask dist-check` asks for. It prints its
    /// verdict and exits; it starts no session.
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

    /// Whether this role takes plugin files (`--plugin PATH`, `--watch`).
    pub fn loads_plugins(self) -> bool {
        matches!(self, Role::Guardian | Role::Compositor | Role::Check)
    }
}

/// The text `--help` ends with: where the plugins come from.
const AFTER_HELP: &str = "\
Which plugins run: every bundled plugin unless config.kdl switches it off (`window-menu false`), then every plugin with a block \
in config.kdl, in the order the blocks are written, then each --plugin PATH. A plugin is found by its block's `path`, else in \
$XDG_CONFIG_HOME/gnoblin/plugins/, the XDG data directories' gnoblin/plugins/, and the bundled plugins beside the core. \
Edits to config.kdl apply live; `gnoblinctl plugin list` shows what runs.";

/// The command line.
///
/// `--version` prints the version the IPC serves. `--role` is the guardian's children's flag and is shown under its own
/// heading, not among the plugin options.
pub fn command() -> Command {
    Command::new("gnoblin")
        .about("Gnoblin session entry point: starts the compositor and its plugins.")
        .version(version_line())
        .after_help(AFTER_HELP)
        .arg(
            Arg::new("plugin")
                .long("plugin")
                .value_name("PATH")
                .action(ArgAction::Append)
                .value_parser(value_parser!(PathBuf))
                .help(
                    "Also run this plugin module (`./target/debug/libmyplugin.so`), after the ones config.kdl enables. \
                     Relative to the working directory; may be given more than once.",
                ),
        )
        .arg(
            Arg::new("watch")
                .long("watch")
                .action(ArgAction::SetTrue)
                .requires("plugin")
                .help("Reload each --plugin module when it is rebuilt. A block in config.kdl says `watch true` instead."),
        )
        .next_help_heading("Roles (what the session starts its children as)")
        .arg(
            Arg::new("role")
                .long("role")
                .value_name("ROLE")
                .default_value("guardian")
                .value_parser(Role::ALL.map(Role::name))
                .help(
                    "The role this process plays. The default, `guardian`, supervises the session; `compositor` runs it \
                     in the foreground with its plugin host; `services` runs the D-Bus agents and `check` the dry run of one \
                     plugin module (--plugin PATH).",
                ),
        )
}

/// The plugin modules the command line adds, in order.
pub fn plugins_from_matches(matches: &ArgMatches) -> Vec<PathBuf> {
    matches
        .get_many::<PathBuf>("plugin")
        .map(|paths| paths.cloned().collect())
        .unwrap_or_default()
}

/// Whether a boolean flag was given.
pub fn flag(matches: &ArgMatches, name: &str) -> bool {
    matches.get_flag(name)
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
    use super::{Role, command, flag, from_matches, plugins_from_matches, version_line};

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
    fn the_command_line_defaults_to_the_guardian() {
        let matches = command().try_get_matches_from(["gnoblin"]).expect("no flag is fine");
        assert_eq!(from_matches(&matches), Ok(Role::Guardian));
        assert!(plugins_from_matches(&matches).is_empty());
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
    fn each_plugin_flag_adds_a_plugin_in_order() {
        let matches = command()
            .try_get_matches_from(["gnoblin", "--plugin", "./liba.so", "--watch", "--plugin", "./libb.so"])
            .expect("the flags are accepted");
        assert_eq!(
            plugins_from_matches(&matches),
            [
                std::path::PathBuf::from("./liba.so"),
                std::path::PathBuf::from("./libb.so")
            ]
        );
        assert!(flag(&matches, "watch"));
    }

    #[test]
    fn a_positional_path_a_watch_alone_and_the_removed_flags_are_usage_errors() {
        for words in [
            &["gnoblin", "./x.so"][..],
            &["gnoblin", "--watch"][..],
            &["gnoblin", "--isolate"][..],
            &["gnoblin", "--list-plugins"][..],
            &["gnoblin", "--role", "plugin"][..],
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
