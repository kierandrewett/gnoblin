//! The clap command tree, built from the generated table, and the parse of one
//! command line into an [`Invocation`].
//!
//! The tree is built with clap's builder API because it is generated: every object
//! the schema declares becomes a subcommand, every declared property becomes a
//! possible value of `get`'s `PROPERTY` argument, and every declared method a
//! possible value of `call`'s `METHOD`, so a member the schema does not declare is
//! refused by the parser with a usage error (exit 2) rather than sent to the
//! compositor to be refused there.
//!
//! Arguments are `NAME=VALUE` pairs typed by the schema rather than a generated
//! `--flag` per parameter. One shape covers every method the schema can ever
//! declare, keeps `call <method> [args]` as designed, and makes the type of each
//! argument come from the same table the graph validates against.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use clap::builder::{PossibleValue, PossibleValuesParser};
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};

use gnoblin_model::Fields;

use crate::args;
use crate::logs::{self, Filter};
use crate::plugin;
use crate::tree::{self, CliObject};
use crate::verbs;

/// The shells `completions` writes a script for.
pub(crate) const SHELLS: &[&str] = &["bash", "zsh", "fish"];

/// The levels `log --level` accepts, as the writer names them.
pub(crate) const LEVELS: &[&str] = &["TRACE", "DEBUG", "INFO", "WARN", "ERROR"];

/// What one command line asked for.
#[derive(Debug)]
pub(crate) enum Invocation {
    /// An object's subcommand.
    Object {
        object: &'static CliObject,
        action: ObjectAction,
        json: bool,
    },
    /// Decode frames from a recorded stream.
    IpcDump { source: DumpSource },
    /// Write a completion script.
    Completions { shell: Shell, output: Option<PathBuf> },
    /// Print the logged records, or follow them.
    Log { request: Box<logs::LogRequest> },
    /// Rebuild a plugin project on every save of its source.
    PluginWatch { request: plugin::watch::WatchRequest },
    /// A hand-written verb: the session's state, the version, or a config check.
    Verb { verb: verbs::Verb, json: bool },
}

/// The action taken on an object.
#[derive(Debug)]
pub(crate) enum ObjectAction {
    /// Every live object of the type, from the subscription snapshot.
    List,
    /// One object, or one of its properties.
    Get { id: u64, property: Option<String> },
    /// Observations for the type as they arrive.
    Watch { id: Option<u64>, count: Option<u64> },
    /// One method call and the operation it returns.
    Call {
        id: u64,
        method: &'static tree::CliMethod,
        arguments: Fields,
    },
}

/// Where `ipc dump` reads its frames.
#[derive(Debug)]
pub(crate) enum DumpSource {
    /// Standard input, so the command can sit at the end of a pipe.
    Stdin,
    /// A recorded stream on disk.
    File(PathBuf),
}

/// One of the shells `completions` knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    Bash,
    Zsh,
    Fish,
}

impl Shell {
    /// The script generator for this shell.
    pub(crate) fn generator(self) -> clap_complete::Shell {
        match self {
            Shell::Bash => clap_complete::Shell::Bash,
            Shell::Zsh => clap_complete::Shell::Zsh,
            Shell::Fish => clap_complete::Shell::Fish,
        }
    }

    /// The shell named on the command line.
    fn parse(text: &str) -> Shell {
        match text {
            "bash" => Shell::Bash,
            "zsh" => Shell::Zsh,
            "fish" => Shell::Fish,
            other => unreachable!("clap accepted `{other}` as a shell"),
        }
    }
}

/// Why a command line was not accepted, and what to do about it.
///
/// `help` and `version` are not failures: clap renders them for a request that
/// asked for them, and the text belongs on standard output with exit 0. Every
/// other refusal is a usage error and belongs on standard error with exit 2.
#[derive(Debug)]
pub(crate) struct Usage {
    pub(crate) text: String,
    pub(crate) help: bool,
}

impl Usage {
    /// The exit code this refusal reports.
    pub(crate) fn exit_code(&self) -> u8 {
        if self.help { 0 } else { 2 }
    }
}

/// The whole tree.
pub(crate) fn command_tree() -> Command {
    let mut root = Command::new("gnoblinctl")
        .about("Command line client for the Gnoblin IPC.")
        .version(env!("CARGO_PKG_VERSION"))
        .after_help(format!(
            "Speaks IPC {} and nothing else: a compositor at another version is refused with both versions named.\n\
             The socket is $GNOBLIN_IPC_SOCKET, or $XDG_RUNTIME_DIR/gnoblin/ipc.sock.",
            tree::ipc_version()
        ))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print JSON instead of text, for scripts."),
        );
    let mut verbs = verb_commands();
    for object in tree::OBJECTS {
        let command = object_command(object);
        root = root.subcommand(match verbs.iter().position(|verb| verb.get_name() == object.command) {
            Some(index) => merge_object(verbs.remove(index), command),
            None => command,
        });
    }
    for command in verbs {
        root = root.subcommand(command);
    }
    root.subcommand(ipc_command())
        .subcommand(completions_command())
        .subcommand(log_command())
}

/// A hand-written verb and a schema object with one name are one command: the verb's
/// subcommands and the object's (`list`, `watch`) side by side, under the verb's help. Clap
/// resolves a repeated name to its first declaration, so a second `config` would hide every
/// verb of the first.
fn merge_object(verb: Command, object: Command) -> Command {
    object.get_subcommands().fold(verb, |merged, subcommand| {
        assert!(
            merged.find_subcommand(subcommand.get_name()).is_none(),
            "`{} {}` is declared twice",
            merged.get_name(),
            subcommand.get_name()
        );
        merged.subcommand(subcommand.clone())
    })
}

/// One object's subcommands.
fn object_command(object: &'static CliObject) -> Command {
    let mut command = Command::new(object.command)
        .about(format!(
            "Objects of type `{}` in the `{}` namespace.",
            object.name, object.namespace
        ))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(Command::new("list").about("List every live object of this type."));
    if !object.properties.is_empty() {
        command = command.subcommand(get_command(object));
    }
    command = command.subcommand(watch_command(object));
    if !object.methods.is_empty() {
        command = command.subcommand(call_command(object));
    }
    command
}

/// `get <ID> [PROPERTY]`.
fn get_command(object: &'static CliObject) -> Command {
    Command::new("get")
        .about("Print one object, or one property of it.")
        .arg(
            Arg::new("id")
                .value_name("ID")
                .required(true)
                .value_parser(value_parser!(u64))
                .help("The compositor's identity for the object."),
        )
        .arg(
            Arg::new("property")
                .value_name("PROPERTY")
                .value_parser(PossibleValuesParser::new(
                    object
                        .properties
                        .iter()
                        .map(|property| PossibleValue::new(property.name).help(property.ty)),
                ))
                .help("One declared property, instead of every one."),
        )
}

/// `watch [ID] [--count N]`.
fn watch_command(object: &'static CliObject) -> Command {
    let signals = if object.signals.is_empty() {
        "the schema declares no signals".to_owned()
    } else {
        let names: Vec<&str> = object.signals.iter().map(|signal| signal.name).collect();
        format!("declared signals: {}", names.join(", "))
    };
    Command::new("watch")
        .about(format!(
            "Print every observation of a `{}` as it arrives ({signals}).",
            object.name
        ))
        .arg(
            Arg::new("id")
                .value_name("ID")
                .value_parser(value_parser!(u64))
                .help("One object, instead of every object of this type."),
        )
        .arg(
            Arg::new("count")
                .long("count")
                .value_name("N")
                .value_parser(value_parser!(u64))
                .help("Stop after N observations, so a script does not have to kill the command."),
        )
}

/// `call <ID> <METHOD> [NAME=VALUE ...]`.
fn call_command(object: &'static CliObject) -> Command {
    Command::new("call")
        .about("Call a declared method and wait for its operation to finish.")
        .arg(
            Arg::new("id")
                .value_name("ID")
                .required(true)
                .value_parser(value_parser!(u64))
                .help("The compositor's identity for the object."),
        )
        .arg(
            Arg::new("method")
                .value_name("METHOD")
                .required(true)
                .value_parser(PossibleValuesParser::new(object.method_names()))
                .help("One declared method."),
        )
        .arg(
            Arg::new("arguments")
                .value_name("NAME=VALUE")
                .num_args(0..)
                .action(ArgAction::Append)
                .help("Every parameter the method declares, typed by the schema."),
        )
}

/// `ipc <COMMAND>`.
fn ipc_command() -> Command {
    Command::new("ipc")
        .about("Inspect the IPC itself.")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("dump")
                .about("Decode IPC frames into readable lines, with secret payloads dropped.")
                .arg(
                    Arg::new("source")
                        .value_name("FILE")
                        .default_value("-")
                        .value_parser(value_parser!(PathBuf))
                        .help("A recorded frame stream, or `-` to read a pipe on standard input."),
                ),
        )
}

/// `completions <SHELL> [--output PATH]`.
fn completions_command() -> Command {
    Command::new("completions")
        .about("Write a shell completion script for this tree.")
        .arg(
            Arg::new("shell")
                .value_name("SHELL")
                .required(true)
                .value_parser(PossibleValuesParser::new(SHELLS)),
        )
        .arg(
            Arg::new("output")
                .long("output")
                .value_name("PATH")
                .value_parser(value_parser!(PathBuf))
                .help("Write to PATH instead of standard output; `build/completions/` is gitignored."),
        )
}

/// `log` with its filters, time bounds and follow options.
fn log_command() -> Command {
    Command::new("log")
        .about("Print the logged records, oldest first, from gnoblin.jsonl.")
        .arg(
            Arg::new("dir")
                .long("dir")
                .value_name("DIR")
                .value_parser(value_parser!(PathBuf))
                .help("The log directory to read; defaults to $XDG_STATE_HOME/gnoblin/log."),
        )
        .arg(
            Arg::new("level")
                .long("level")
                .value_name("LEVEL")
                .ignore_case(true)
                .value_parser(PossibleValuesParser::new(LEVELS))
                .help("Only records at this level or above."),
        )
        .arg(
            Arg::new("role")
                .long("role")
                .value_name("ROLE")
                .help("Only records written by this process role."),
        )
        .arg(
            Arg::new("target")
                .long("target")
                .value_name("TARGET")
                .help("Only records whose event target matches exactly."),
        )
        .arg(
            Arg::new("plugin")
                .long("plugin")
                .value_name("NAME")
                .help("Only records about this plugin, as config.kdl names it (`plugin list` shows the names)."),
        )
        .arg(Arg::new("since").long("since").value_name("TIME").help(
            "Only records at or after this time: RFC 3339 (2026-11-06T09:00:00Z), or an age such as 10m, 2h or 1d.",
        ))
        .arg(
            Arg::new("until")
                .long("until")
                .value_name("TIME")
                .help("Only records before this time, in the same forms as --since."),
        )
        .arg(
            Arg::new("follow")
                .long("follow")
                .action(ArgAction::SetTrue)
                .conflicts_with("until")
                .help("Keep printing new records as they are written, until interrupted."),
        )
        .arg(
            Arg::new("interval")
                .long("interval")
                .value_name("DURATION")
                .requires("follow")
                .help("How often --follow polls the log: 500ms or 2s. Defaults to 500ms."),
        )
        .arg(
            Arg::new("limit")
                .long("limit")
                .value_name("N")
                .default_value("100")
                .value_parser(value_parser!(u32).range(1..))
                .help("The most records to print, newest last."),
        )
}

/// The hand-written verbs. Each asks the session one fixed question, so they are
/// written out here rather than generated from the schema.
fn verb_commands() -> Vec<Command> {
    vec![
        Command::new("ping").about("Exit 0 when the compositor answers the handshake."),
        Command::new("status").about("The session's state, its revision and the lock."),
        Command::new("lock").about("Lock the session and wait until the cover is up."),
        Command::new("logout").about(verbs::SessionAction::Logout.about()),
        Command::new("poweroff").about(verbs::SessionAction::Poweroff.about()),
        Command::new("reboot").about(verbs::SessionAction::Reboot.about()),
        Command::new("suspend").about(verbs::SessionAction::Suspend.about()),
        Command::new("hibernate").about(verbs::SessionAction::Hibernate.about()),
        Command::new("version").about("The Gnoblin version and the IPC version this connection speaks."),
        Command::new("plugin")
            .about(
                "The session's plugins: list them, call a function one exports, check a plugin file, or rebuild a plugin \
                 project on every save. Edit config.kdl to switch one on or off; the session applies it live.",
            )
            .subcommand_required(true)
            .arg_required_else_help(true)
            .subcommand(
                Command::new("list")
                    .about("Every plugin in load order: its state, where its file came from, its generation and its last error."),
            )
            .subcommand(
                Command::new("call")
                    .about("Call the function a plugin exports as NAME and print its answer.")
                    .long_about(
                        "Call the function a plugin exports as NAME and print its answer. Each ARG is read as a bare value is \
                         in config.kdl: true, false, an integer, a decimal number, or else text. When two plugins export one \
                         name, the one earlier in load order runs it. Needs the session owner's connection.",
                    )
                    .arg(
                        Arg::new("name")
                            .value_name("NAME")
                            .required(true)
                            .help("The export's name, such as osd::show (`plugin list` shows each plugin's exports)."),
                    )
                    .arg(
                        Arg::new("arguments")
                            .value_name("ARG")
                            .num_args(0..)
                            .action(ArgAction::Append)
                            .help("The export's arguments, in order; put `--` before one that starts with a dash, such as -5."),
                    ),
            )
            .subcommand(
                Command::new("check")
                    .about("Load one plugin file the way a session would, over an empty desktop, and say whether it starts.")
                    .long_about(
                        "Load one plugin file the way a session would, over an empty desktop, and say whether it starts: \
                         `ok`, or the loader's error and exit 1. Nothing is shown and no session is needed. The file is \
                         relative to the working directory.",
                    )
                    .arg(
                        Arg::new("path")
                            .value_name("PATH")
                            .required(true)
                            .value_parser(value_parser!(PathBuf))
                            .help("The plugin module, such as ./target/debug/libmyplugin.so."),
                    ),
            )
            .subcommand(
                Command::new("watch")
                    .about("Rebuild a native plugin with cargo on every save of its source; a session that runs it loads the new library.")
                    .long_about(
                        "Run `cargo build` in DIR now and again on every save of a Rust source file or a Cargo manifest \
                         under it, until interrupted. A session that runs the plugin's library loads each new build; a \
                         build that fails prints the compiler's errors here and leaves the library, so the running plugin \
                         stays. No session is needed.",
                    )
                    .arg(
                        Arg::new("dir")
                            .value_name("DIR")
                            .value_parser(value_parser!(PathBuf))
                            .help("The plugin's project: a directory with a Cargo.toml, or the Cargo.toml. Default: the working directory."),
                    )
                    .arg(
                        Arg::new("once")
                            .long("once")
                            .action(ArgAction::SetTrue)
                            .help("Build once and exit with the build's status."),
                    )
                    .arg(
                        Arg::new("release")
                            .long("release")
                            .action(ArgAction::SetTrue)
                            .help("Build with cargo's release profile."),
                    )
                    .arg(
                        Arg::new("debounce")
                            .long("debounce")
                            .value_name("MS")
                            .value_parser(value_parser!(u64))
                            .help("How long to wait after a save for the next one before building. Defaults to 100."),
                    )
                    .arg(
                        Arg::new("cargo_args")
                            .value_name("CARGO_ARGS")
                            .num_args(0..)
                            .last(true)
                            .allow_hyphen_values(true)
                            .help("More arguments for `cargo build`, after `--`, such as -- --features x."),
                    ),
            ),
        Command::new("config")
            .about("Read or reload the configuration, or check a file against the runtime's parser.")
            .subcommand_required(true)
            .arg_required_else_help(true)
            .subcommand(Command::new("get").about("Print the configuration the compositor last accepted."))
            .subcommand(
                Command::new("reload")
                    .about(
                        "Read the session's configuration file and its includes again (an error that leaves no document \
                         keeps the running configuration; a section that does not validate keeps its last value).",
                    ),
            )
            .subcommand(
                Command::new("validate")
                    .about("Check a configuration file against the runtime's parser.")
                    .long_about(
                        "Check a configuration file against the runtime's parser. With no FILE it checks the file the \
                         running session reads (`gnoblin --config FILE`, else config.kdl), or your config.kdl in the config \
                         directory when no session answers; a missing one is valid: the session starts from the built-in \
                         configuration. The file and everything it includes are read, merged and checked against the \
                         configuration schema, and each problem names the file, line and column it was written at.",
                    )
                    .arg(
                        Arg::new("file")
                            .value_name("FILE")
                            .required(false)
                            .value_parser(value_parser!(PathBuf))
                            .help("The config.kdl to check. Default: the session's configuration file."),
                    ),
            )
    ]
}

/// Parse one command line, without the program name.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Invocation, Usage> {
    let matches = match command_tree().try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) => {
            return Err(Usage {
                text: error.render().to_string(),
                help: matches!(
                    error.kind(),
                    clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
                ),
            });
        }
    };
    let json = matches.get_flag("json");
    let (name, sub) = matches.subcommand().expect("a subcommand is required");
    let invocation = match name {
        "ipc" => ipc_invocation(sub)?,
        "completions" => completions_invocation(sub)?,
        "log" => log_invocation(sub, json)?,
        "ping" => Invocation::Verb {
            verb: verbs::Verb::Ping,
            json,
        },
        "lock" => Invocation::Verb {
            verb: verbs::Verb::Lock,
            json,
        },
        "logout" | "poweroff" | "reboot" | "suspend" | "hibernate" => Invocation::Verb {
            verb: verbs::Verb::Session(verbs::SessionAction::from_name(name).expect("a session verb")),
            json,
        },
        "status" => Invocation::Verb {
            verb: verbs::Verb::Status,
            json,
        },
        "version" => Invocation::Verb {
            verb: verbs::Verb::Version,
            json,
        },
        "config" => config_invocation(sub, json)?,
        "plugin" => plugin_invocation(sub, json),
        command => {
            let object = tree::CliObject::find(command).expect("every subcommand comes from the generated tree");
            object_invocation(object, sub, json)?
        }
    };
    Ok(invocation)
}

/// The `ipc` subcommands.
fn ipc_invocation(matches: &ArgMatches) -> Result<Invocation, Usage> {
    let (name, sub) = matches.subcommand().expect("a subcommand is required");
    debug_assert_eq!(name, "dump");
    let source = match sub.get_one::<PathBuf>("source") {
        Some(path) if path != Path::new("-") => DumpSource::File(path.clone()),
        _ => DumpSource::Stdin,
    };
    Ok(Invocation::IpcDump { source })
}

/// The `completions` subcommand.
fn completions_invocation(matches: &ArgMatches) -> Result<Invocation, Usage> {
    let shell = Shell::parse(matches.get_one::<String>("shell").expect("clap requires the shell"));
    let output = matches.get_one::<PathBuf>("output").cloned();
    Ok(Invocation::Completions { shell, output })
}

/// The `config` subcommands. `get` asks the session; `validate` reads a file, asking the session only which file it reads;
/// `list` and `watch` are the schema object's actions.
fn config_invocation(matches: &ArgMatches, json: bool) -> Result<Invocation, Usage> {
    let (name, sub) = matches.subcommand().expect("a subcommand is required");
    let verb = match name {
        "get" => verbs::Verb::ConfigGet,
        "reload" => verbs::Verb::ConfigReload,
        "validate" => verbs::Verb::ConfigValidate {
            path: sub.get_one::<PathBuf>("file").cloned(),
        },
        "list" | "watch" => {
            let object = tree::CliObject::find("config").expect("the schema declares the `config` object");
            return object_invocation(object, matches, json);
        }
        other => unreachable!("clap refuses `config {other}`"),
    };
    Ok(Invocation::Verb { verb, json })
}

/// The `plugin` subcommands: `list` and `call`, which ask the session, and `check` and `watch`, which need none.
fn plugin_invocation(matches: &ArgMatches, json: bool) -> Invocation {
    let (name, sub) = matches.subcommand().expect("a subcommand is required");
    let verb = match name {
        "list" => verbs::Verb::PluginList,
        "call" => verbs::Verb::PluginCall {
            name: sub.get_one::<String>("name").cloned().expect("clap requires NAME"),
            arguments: sub
                .get_many::<String>("arguments")
                .map(|values| values.cloned().collect())
                .unwrap_or_default(),
        },
        "check" => verbs::Verb::PluginCheck {
            path: sub.get_one::<PathBuf>("path").cloned().expect("clap requires PATH"),
        },
        "watch" => return plugin_watch_invocation(sub),
        other => unreachable!("clap refuses `plugin {other}`"),
    };
    Invocation::Verb { verb, json }
}

/// `plugin watch`: the project, the mode and the arguments for cargo.
fn plugin_watch_invocation(matches: &ArgMatches) -> Invocation {
    let mut cargo_args = Vec::new();
    if matches.get_flag("release") {
        cargo_args.push("--release".to_owned());
    }
    cargo_args.extend(matches.get_many::<String>("cargo_args").into_iter().flatten().cloned());
    Invocation::PluginWatch {
        request: plugin::watch::WatchRequest {
            project: matches
                .get_one::<PathBuf>("dir")
                .cloned()
                .unwrap_or_else(|| PathBuf::from(".")),
            once: matches.get_flag("once"),
            debounce: matches
                .get_one::<u64>("debounce")
                .map_or(plugin::watch::WatchRequest::DEFAULT_DEBOUNCE, |ms| {
                    std::time::Duration::from_millis(*ms)
                }),
            cargo_args,
        },
    }
}

/// A refusal of the `log` options, with the message the parser produced.
fn log_usage(message: String) -> Usage {
    Usage {
        text: format!("error: {message}\n"),
        help: false,
    }
}

/// The `log` subcommand.
fn log_invocation(matches: &ArgMatches, json: bool) -> Result<Invocation, Usage> {
    let dir = matches.get_one::<PathBuf>("dir").cloned();
    let filter = Filter {
        min_level: matches
            .get_one::<String>("level")
            .map(|level| level.to_ascii_uppercase()),
        role: matches.get_one::<String>("role").cloned(),
        target: matches.get_one::<String>("target").cloned(),
        plugin: matches.get_one::<String>("plugin").cloned(),
        ..Filter::default()
    };
    let limit = *matches
        .get_one::<u32>("limit")
        .expect("clap supplies the default limit") as usize;
    let time = |name: &str| {
        matches
            .get_one::<String>(name)
            .map(|text| logs::parse_bound(text).map_err(log_usage))
            .transpose()
    };
    let since = time("since")?;
    let until = time("until")?;
    let follow = matches
        .get_flag("follow")
        .then(|| match matches.get_one::<String>("interval") {
            Some(text) => logs::parse_interval(text).map_err(log_usage),
            None => Ok(logs::DEFAULT_INTERVAL),
        })
        .transpose()?;
    Ok(Invocation::Log {
        request: Box::new(logs::LogRequest {
            dir,
            filter,
            limit,
            since,
            until,
            follow,
            json,
        }),
    })
}

/// One object's action.
fn object_invocation(object: &'static CliObject, matches: &ArgMatches, json: bool) -> Result<Invocation, Usage> {
    let (name, sub) = matches.subcommand().expect("a subcommand is required");
    let action = match name {
        "list" => ObjectAction::List,
        "get" => {
            let id = *sub.get_one::<u64>("id").expect("clap requires the id");
            let property = sub.get_one::<String>("property").cloned();
            ObjectAction::Get { id, property }
        }
        "watch" => {
            let id = sub.get_one::<u64>("id").copied();
            let count = sub.get_one::<u64>("count").copied();
            ObjectAction::Watch { id, count }
        }
        "call" => {
            let id = *sub.get_one::<u64>("id").expect("clap requires the id");
            let method_name = sub.get_one::<String>("method").expect("clap requires the method");
            let method = object.method(method_name).expect("clap accepts only declared methods");
            let tokens: Vec<String> = sub
                .get_many::<String>("arguments")
                .map(|values| values.cloned().collect())
                .unwrap_or_default();
            let arguments = args::parse(method, &tokens).map_err(|text| Usage { text, help: false })?;
            ObjectAction::Call { id, method, arguments }
        }
        other => unreachable!("`{other}` is not a generated action"),
    };
    Ok(Invocation::Object { object, action, json })
}
