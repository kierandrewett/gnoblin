//! The verbs that are not object actions: `status`, `version`, `ping` and `config`.
//!
//! The object verbs are generated from the schema because an object's members are
//! the schema's to declare. These are different: each one asks the session a fixed
//! question, so they are written by hand and print the answer in the same two forms
//! as everything else, text for a person and `--json` for a script. Decision 5 of
//! the runtime surface plan keeps this set to what is built; a verb is added only
//! with the member that answers it.
//!
//! `config validate` checks a configuration file on disk, read with its includes and checked by the configuration layer, as the
//! session reads it. The session is asked only which file it reads (its `config_file`), when no file is named and one answers.
//! `plugin check` opens no connection at all: it runs the launcher's dry run of one plugin file.

use std::io::Write;
use std::path::{Path, PathBuf};

use gnoblin_client::wire::NoticeKind;
use gnoblin_client::{Client, ClientError, Event, SessionLock, Transport};
use gnoblin_model::{Filter, ObjectView, Snapshot, TypeKey, Value};
use serde_json::{Value as Json, json};

use crate::commands::Failure;

/// One hand-written verb.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verb {
    /// Exit 0 when the compositor answers the handshake.
    Ping,
    /// The session state, the revision and the lock.
    Status,
    /// Take the session lock and wait until the cover is up.
    Lock,
    /// Ask the session to end, or to hand the machine to logind: the session's method of this name.
    Session(SessionAction),
    /// The Gnoblin version and the IPC version this connection speaks.
    Version,
    /// The configuration document the compositor last accepted.
    ConfigGet,
    /// Read the configuration again: `config.kdl` and its includes when the session has one, else the plugin's document.
    ConfigReload,
    /// Check a configuration file on disk: the session's own when no path is named.
    ConfigValidate { path: Option<PathBuf> },
    /// Every plugin of the session, read-only.
    PluginList,
    /// Call the function a plugin exports as `name` with `arguments`, and print its answer.
    PluginCall { name: String, arguments: Vec<String> },
    /// The dry run of one plugin file, without a session.
    PluginCheck { path: PathBuf },
}

/// The session methods that have a verb of their own. Each takes no arguments and asks the session to do what
/// its name says; the session decides, and the answer is the operation's outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionAction {
    /// End the session.
    Logout,
    /// Power the machine off through logind.
    Poweroff,
    /// Restart the machine through logind.
    Reboot,
    /// Suspend the machine through logind.
    Suspend,
    /// Hibernate the machine through logind.
    Hibernate,
}

impl SessionAction {
    /// The verb, which is also the name of the session method it calls.
    pub(crate) const ALL: [SessionAction; 5] = [
        SessionAction::Logout,
        SessionAction::Poweroff,
        SessionAction::Reboot,
        SessionAction::Suspend,
        SessionAction::Hibernate,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            SessionAction::Logout => "logout",
            SessionAction::Poweroff => "poweroff",
            SessionAction::Reboot => "reboot",
            SessionAction::Suspend => "suspend",
            SessionAction::Hibernate => "hibernate",
        }
    }

    /// The one line `--help` shows.
    pub(crate) fn about(self) -> &'static str {
        match self {
            SessionAction::Logout => "End the session.",
            SessionAction::Poweroff => {
                "Power the machine off. Asks nothing: the power menu is the one that asks first."
            }
            SessionAction::Reboot => "Restart the machine. Asks nothing: the power menu is the one that asks first.",
            SessionAction::Suspend => "Suspend the machine. Asks nothing: the power menu is the one that asks first.",
            SessionAction::Hibernate => {
                "Hibernate the machine; refused `unsupported` when the machine cannot. Asks nothing."
            }
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<SessionAction> {
        Self::ALL.into_iter().find(|action| action.name() == name)
    }
}

/// Run a verb that needs the compositor.
///
/// `ConfigValidate` and `PluginCheck` are also accepted here so the match is total; the binary routes both past the
/// connection (`ConfigValidate` asks the connection only for the session's file).
pub(crate) fn execute<T: Transport>(
    client: &mut Client<T>,
    verb: &Verb,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let outcome = match verb {
        Verb::Ping => ping(json, out),
        Verb::Status => status(client, json, out),
        Verb::Lock => lock(client, json, out),
        Verb::Session(action) => session_action(client, *action, json, out),
        Verb::Version => version(client, json, out),
        Verb::ConfigGet => config_get(client, json, out),
        Verb::ConfigReload => config_reload(client, json, out),
        Verb::ConfigValidate { path } => validate(path.as_deref(), session_report(client), json, out),
        Verb::PluginList => crate::plugin::list(client, json, out),
        Verb::PluginCall { name, arguments } => crate::plugin::call(client, name, arguments, json, out),
        Verb::PluginCheck { path } => crate::plugin::check(path, json, out),
    };
    match outcome {
        Ok(code) => code,
        Err(failure) => failure.report(err, json),
    }
}

/// `ping`: reaching this point means the handshake succeeded.
fn ping(json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let result = if json {
        writeln!(out, "{}", json!({"ping": "pong"}))
    } else {
        writeln!(out, "pong")
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// `status`: the session's state, read from one snapshot.
fn status<T: Transport>(client: &mut Client<T>, json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let snapshot = client.subscribe(Filter::All).map_err(Failure::Client)?;
    // The lock is the tree's `lock` node. A compositor with none, or one that does not let this connection
    // observe it, reports the lock as unavailable: never as unlocked.
    let lock = match client.watch_lock() {
        Ok(state) => Some(state),
        Err(ClientError::Refused { code, .. }) if code == "not-found" || code == "not-owner" => None,
        Err(error) => return Err(Failure::Client(error)),
    };
    let report = StatusReport::new(&snapshot, lock);
    let result = if json {
        writeln!(out, "{}", report.json())
    } else {
        write!(out, "{}", report.text())
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// How long `lock` waits for the cover before it reports a failure.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// `lock`: the `lock` call on the tree's lock node, then a read until the node says `locked`. The call has no answer of
/// its own, so a lock that falls back to `not-locked`, or never confirms, is a failure: a script that locks and then acts
/// must not take a queued request for a protected screen. A session that is already locked is `ok`.
fn lock<T: Transport>(client: &mut Client<T>, json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let unconfirmed = |message: &str| Failure::Refusal {
        code: "not-locked".to_owned(),
        message: message.to_owned(),
    };
    let state = client.watch_lock().map_err(Failure::Client)?;
    if state != SessionLock::Locked {
        if state == SessionLock::NotLocked {
            client.lock_session().map_err(Failure::Client)?;
        }
        // A transport with no read deadline (the in-process one) is read to its end instead.
        let _ = client.set_read_timeout(Some(LOCK_WAIT));
        loop {
            match client.next_event() {
                Ok(Event::Lock(SessionLock::Locked)) => break,
                Ok(Event::Lock(SessionLock::NotLocked)) => {
                    return Err(unconfirmed("the compositor did not take the lock"));
                }
                Ok(_) => {}
                Err(ClientError::Idle | ClientError::Disconnected) => {
                    return Err(unconfirmed("the compositor did not confirm the lock"));
                }
                Err(error) => return Err(Failure::Client(error)),
            }
        }
    }
    let result = if json {
        writeln!(out, "{}", json!({"lock_state": "locked"}))
    } else {
        writeln!(out, "locked")
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// `logout`, `poweroff`, `reboot`, `suspend` and `hibernate`: the session object's method of the same name, and the
/// operation's outcome, as `session call` prints it.
fn session_action<T: Transport>(
    client: &mut Client<T>,
    action: SessionAction,
    json: bool,
    out: &mut dyn Write,
) -> Result<u8, Failure> {
    let snapshot = client.subscribe(Filter::All).map_err(Failure::Client)?;
    let session = find(&snapshot, "session").ok_or_else(|| Failure::Refusal {
        code: "no-session".to_owned(),
        message: format!(
            "the compositor publishes no session object, so it cannot {}",
            action.name()
        ),
    })?;
    crate::commands::call(
        client,
        session.id().get(),
        action.name(),
        &gnoblin_model::Fields::new(),
        json,
        out,
    )
}

/// What `status` reports. The lock is absent from a compositor that publishes no
/// lock node; that is reported as unavailable rather than as unlocked.
#[derive(Debug, PartialEq, Eq)]
struct StatusReport {
    revision: u64,
    lock_available: bool,
    lock_state: Option<&'static str>,
}

impl StatusReport {
    /// The report for `snapshot` and the lock node's state, `None` when the tree has none. `locked` is the
    /// whole embargo: a lock that is still `pending` already hides the desktop.
    fn new(snapshot: &Snapshot, lock: Option<SessionLock>) -> StatusReport {
        StatusReport {
            revision: snapshot.revision().get(),
            lock_available: lock.is_some(),
            lock_state: lock.map(|state| if state.covers() { "locked" } else { "unlocked" }),
        }
    }

    fn json(&self) -> Json {
        json!({
            "state": "running",
            "revision": self.revision,
            "lock_available": self.lock_available,
            "lock_state": self.lock_state,
        })
    }

    fn text(&self) -> String {
        let lock = match (self.lock_available, self.lock_state) {
            (false, _) => "unavailable".to_owned(),
            (true, Some(state)) => state.to_owned(),
            (true, None) => "unknown".to_owned(),
        };
        format!("state     running\nrevision  {}\nlock      {lock}\n", self.revision)
    }
}

/// `version`: the Gnoblin build and the IPC version this connection speaks.
fn version<T: Transport>(client: &mut Client<T>, json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let snapshot = client.subscribe(Filter::All).map_err(Failure::Client)?;
    let session = find(&snapshot, "session").ok_or_else(|| Failure::Refusal {
        code: "no-session".to_owned(),
        message: "the compositor publishes no session object, so it has no version to report".to_owned(),
    })?;
    let gnoblin = match session.property("version") {
        Some(Value::Text(version)) => version.clone(),
        _ => {
            return Err(Failure::Refusal {
                code: "protocol".to_owned(),
                message: "the session object has no text `version` property".to_owned(),
            });
        }
    };
    let ipc = client.version().to_string();
    let result = if json {
        writeln!(out, "{}", json!({"gnoblin": gnoblin, "ipc": ipc}))
    } else {
        writeln!(out, "gnoblin {gnoblin}\nipc {ipc}")
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// `config get`: the document the compositor last accepted, with its revision.
///
/// Nothing committed is a normal state (a fresh session), so it is reported as
/// `null` in JSON and as a sentence in text, with exit 0.
fn config_get<T: Transport>(client: &mut Client<T>, json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let current = client.configuration().map_err(Failure::Client)?;
    let result = match current {
        None => {
            if json {
                writeln!(out, "null")
            } else {
                writeln!(out, "no configuration has been committed")
            }
        }
        Some((revision, bytes)) => {
            let document = parse_committed(&bytes)?;
            if json {
                writeln!(out, "{}", json!({"revision": revision, "document": document}))
            } else {
                let pretty = serde_json::to_string_pretty(&document).map_err(|error| Failure::Refusal {
                    code: "invalid-document".to_owned(),
                    message: error.to_string(),
                })?;
                writeln!(out, "revision {revision}\n{pretty}")
            }
        }
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// `config reload`: read the configuration again. A session with a `config.kdl` reads it and its includes itself; any other
/// session asks the runtime to evaluate the plugin again. A document that is refused leaves the last accepted one in force,
/// and the refusal comes back as the compositor's `CONFIG_REJECTED` error with the diagnostic, so it reaches
/// [`Failure::report`] like any other refused request.
///
/// An accepted document can still contain settings the running session does not apply: ones a
/// process reads only when it starts, and ones nothing reads. They are listed after the revision,
/// each on its own line, so a reload never passes silently for a change that did not happen.
fn config_reload<T: Transport>(client: &mut Client<T>, json: bool, out: &mut dyn Write) -> Result<u8, Failure> {
    let reloaded = client.reload_config().map_err(Failure::Client)?;
    let of_kind = |kind| {
        reloaded
            .notices
            .iter()
            .filter(|notice| notice.kind == kind)
            .map(|notice| notice.text.as_str())
            .collect::<Vec<_>>()
    };
    let result = if json {
        writeln!(
            out,
            "{}",
            json!({
                "revision": reloaded.revision,
                "restart_required": of_kind(NoticeKind::RestartRequired),
                "no_effect": of_kind(NoticeKind::NoEffect),
            })
        )
    } else {
        writeln!(out, "reloaded: revision {}", reloaded.revision).and_then(|()| {
            reloaded
                .notices
                .iter()
                .try_for_each(|notice| writeln!(out, "not applied: {}", notice.text))
        })
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// The committed document as JSON. The compositor stores it opaquely, but the
/// runtime writes JSON, so anything else means a runtime this build cannot read.
fn parse_committed(bytes: &[u8]) -> Result<Json, Failure> {
    serde_json::from_slice(bytes).map_err(|error| Failure::Refusal {
        code: "invalid-document".to_owned(),
        message: format!("the committed configuration is not JSON: {error}"),
    })
}

/// `config validate [FILE]`: read a `config.kdl` and everything it includes, and check it the way the session does.
/// Settings a plugin does not own and `output` sections the compositor refuses are reported as warnings; they do not fail it:
/// an `hdr true` the file's own `compositor.renderer` (`software`) cannot drive, and, for the session's own file, every
/// output whose `hdr_refused` says the running session could not drive its section's `hdr`. A valid file is followed by its
/// plugin set: every plugin in load order, whether it is on and the load keys of its section.
///
/// With no `FILE` the session's configuration file is checked: `session.file`, the file the running session reports it
/// reads (`gnoblin --config FILE`, else its `config.kdl`), or `config.kdl` in the config directory when no session answered.
/// That one may be absent: the session then starts from the built-in configuration, which is valid. A file named on the
/// command line must be there.
pub(crate) fn validate(
    path: Option<&Path>,
    session: SessionReport,
    json: bool,
    out: &mut dyn Write,
) -> Result<u8, Failure> {
    let default = session
        .file
        .or_else(|| gnoblin_config::Environment::from_env().config_file());
    // What the session refused is about the file it reads, not about one named on the command line.
    let refusals = if path.is_none() { session.refusals } else { Vec::new() };
    validate_in(path, default, &refusals, json, out)
}

/// What the running session says about its configuration, for `config validate`; empty when no session answered.
#[derive(Debug, Default)]
pub(crate) struct SessionReport {
    /// The file it reads: its `session` object's `config_file`. `None` when it cannot say: no such property, or a session
    /// with no configuration path.
    pub(crate) file: Option<PathBuf>,
    /// One warning for each `output` object whose `hdr_refused` says why the session could not drive its section's `hdr`.
    pub(crate) refusals: Vec<String>,
}

/// [`SessionReport`] of the session at the other end of `client`, read from one snapshot.
pub(crate) fn session_report<T: Transport>(client: &mut Client<T>) -> SessionReport {
    let Ok(snapshot) = client.subscribe(Filter::All) else {
        return SessionReport::default();
    };
    let file = match find(&snapshot, "session").and_then(|session| session.property("config_file")) {
        Some(Value::Text(path)) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => None,
    };
    let output = TypeKey::gnoblin("output");
    let refusals = snapshot
        .objects()
        .iter()
        .filter(|view| view.ty() == &output)
        .filter_map(|view| {
            let Some(Value::Text(reason)) = view.property("hdr_refused") else {
                return None;
            };
            let name = match view.property("name") {
                Some(Value::Text(name)) => name.as_str(),
                _ => "",
            };
            (!reason.is_empty()).then(|| hdr_refusal(name, reason))
        })
        .collect();
    SessionReport { file, refusals }
}

/// The warning for an output whose section's `hdr` the running session refused, with the session's reason.
fn hdr_refusal(connector: &str, reason: &str) -> String {
    format!("warning: output \"{connector}\": the running session refused its section's `hdr`: {reason}")
}

/// [`validate`] with the default file and the session's refusals given, so a test does not read the environment of the
/// test runner.
fn validate_in(
    path: Option<&Path>,
    default: Option<PathBuf>,
    refusals: &[String],
    json: bool,
    out: &mut dyn Write,
) -> Result<u8, Failure> {
    let (path, note) = match path {
        Some(path) => (path.to_path_buf(), None),
        None => {
            let Some(path) = default else {
                return Err(Failure::Refusal {
                    code: "no-config-dir".to_owned(),
                    message:
                        "neither XDG_CONFIG_HOME nor HOME is set, so there is no config directory; name the file: \
                              `gnoblinctl config validate FILE`"
                            .to_owned(),
                });
            };
            // Only a file that is not there is absent; one that cannot be looked at is read, and the reading says why not.
            let absent =
                std::fs::symlink_metadata(&path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
            let note = absent.then(|| {
                format!(
                    "there is no {}; the session starts from the built-in configuration",
                    path.display()
                )
            });
            (path, note)
        }
    };
    let (mut warnings, plugins) = match note {
        Some(_) => (Vec::new(), gnoblin_kdl::PluginSet::new(&[], gnoblin_kdl::BUNDLED)),
        None => validate_kdl(&path)?,
    };
    warnings.extend_from_slice(refusals);
    let result = if json {
        let warnings: Vec<&str> = warnings
            .iter()
            .map(|warning| warning.strip_prefix("warning: ").unwrap_or(warning))
            .collect();
        let plugins: Vec<Json> = plugins
            .plugins()
            .iter()
            .map(|plugin| {
                json!({
                    "name": plugin.name,
                    "enabled": plugin.enabled,
                    "bundled": plugin.bundled,
                    "configured": plugin.configured,
                    "path": plugin.path,
                })
            })
            .collect();
        writeln!(
            out,
            "{}",
            json!({"valid": true, "file": path, "warnings": warnings, "note": note, "plugins": plugins})
        )
    } else {
        let mut text = String::from("valid\n");
        for warning in &warnings {
            text.push_str(warning);
            text.push('\n');
        }
        if let Some(note) = &note {
            text.push_str(&format!("note: {note}\n"));
        }
        // The text names the plugins the file has a block or leaf for; a bundled plugin the file does not mention is on, and
        // `--json` lists every plugin of the set.
        for plugin in plugins.plugins().iter().filter(|plugin| plugin.configured) {
            text.push_str(&plugin_line(plugin));
            text.push('\n');
        }
        write!(out, "{text}")
    };
    result.map_err(Failure::Io)?;
    Ok(0)
}

/// One plugin of the set as `config validate` prints it: `plugin NAME: on|off`, then what it is and its load keys, in load
/// order (`plugin my-tiler: on, path ~/t.so`).
fn plugin_line(plugin: &gnoblin_kdl::PluginEntry) -> String {
    let mut parts = vec![if plugin.enabled { "on" } else { "off" }.to_owned()];
    if plugin.bundled {
        parts.push("bundled".to_owned());
    }
    if let Some(path) = &plugin.path {
        parts.push(format!("path {path}"));
    }
    format!("plugin {}: {}", plugin.name, parts.join(", "))
}

/// Reads `path` with the configuration layer's own reader: parse, includes, merge, lowering and validation.
///
/// The warnings come back as `warning: FILE:LINE:COLUMN: text` lines, with the plugin set the file makes. A problem is a refusal
/// that carries every message, errors and warnings, each with the place it was written.
fn validate_kdl(path: &Path) -> Result<(Vec<String>, gnoblin_kdl::PluginSet), Failure> {
    if let Err(error) = std::fs::metadata(path) {
        return Err(Failure::Refusal {
            code: "io".to_owned(),
            message: format!("cannot read {}: {error}", path.display()),
        });
    }
    let document = gnoblin_config::kdl::read(path, &gnoblin_kdl::Options::default());
    let mut messages = document.messages();
    if document.has_errors() || messages.iter().any(|message| message.starts_with("error: ")) {
        return Err(Failure::Refusal {
            code: "invalid-config".to_owned(),
            message: messages.join("\n"),
        });
    }
    messages.extend(hdr_in_software(&document));
    Ok((messages, document.plugin_set()))
}

/// A warning for each `output` section with `hdr true` in a document whose `compositor.renderer` is `software`: that
/// renderer composes every output in SDR, so the session refuses the section's `hdr` and the output stays SDR. Each names
/// the place `hdr` was written. Any other renderer is the session's to judge with the monitor it drives.
fn hdr_in_software(document: &gnoblin_config::kdl::Document) -> Vec<String> {
    let Some(config) = document.accepted() else {
        return Vec::new();
    };
    let software = config.compositor.as_ref().is_some_and(|compositor| {
        matches!(
            compositor.renderer,
            Some(gnoblin_config::generated::RendererChoice::Software)
        )
    });
    if !software {
        return Vec::new();
    }
    config
        .output
        .iter()
        .flat_map(|outputs| outputs.output.iter())
        .filter(|(_, section)| section.hdr == Some(true))
        .map(|(connector, _)| {
            let written = gnoblin_config::path::Path::root()
                .key("output")
                .key(connector)
                .key("hdr");
            let place = document
                .spans
                .get(&written)
                .map(|span| format!("{}: ", document.loaded.sources.locate(span)))
                .unwrap_or_default();
            format!(
                "warning: {place}output \"{connector}\": `hdr true` is refused while compositor.renderer is software, \
                 which composes every output in SDR; the output stays SDR"
            )
        })
        .collect()
}

/// The first live object of a schema type, by its command name.
fn find<'a>(snapshot: &'a Snapshot, name: &str) -> Option<&'a ObjectView> {
    let key = TypeKey::gnoblin(name);
    snapshot.objects().iter().find(|view| view.ty() == &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_committed_document_must_be_json() {
        assert_eq!(parse_committed(br#"{"a": 1}"#).expect("JSON parses"), json!({"a": 1}));
        let Err(Failure::Refusal { code, .. }) = parse_committed(b"not json") else {
            panic!("a non-JSON document is refused");
        };
        assert_eq!(code, "invalid-document");
    }

    /// Write `text` to a `config.kdl` unique to this test and run `validate` on it.
    fn validate_text(name: &str, text: &str) -> (Result<u8, Failure>, String) {
        let dir = std::env::temp_dir().join(format!("gnoblinctl-validate-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("write the test document");
        let mut out = Vec::new();
        let result = validate(Some(&path), SessionReport::default(), false, &mut out);
        let _ = std::fs::remove_dir_all(&dir);
        (result, String::from_utf8(out).expect("UTF-8 output"))
    }

    fn refusal_message(result: Result<u8, Failure>) -> (String, String) {
        let Err(Failure::Refusal { code, message }) = result else {
            panic!("the document is refused");
        };
        (code, message)
    }

    #[test]
    fn a_valid_document_validates_with_no_warnings() {
        let (result, out) = validate_text("valid", "monitors {\n    global-scale 2\n}\n");
        assert_eq!(result.expect("a valid document"), 0);
        assert_eq!(out, "valid\n");
        let (result, out) = validate_text("empty", "");
        assert_eq!(result.expect("an empty document is valid"), 0);
        assert_eq!(out, "valid\n");
    }

    #[test]
    fn an_old_spelling_is_refused_like_any_other_wrong_value() {
        let (result, _) = validate_text(
            "old-spelling",
            "input {\n    touchpad {\n        tap-button-map \"lrm\"\n    }\n}\n",
        );
        let (code, message) = refusal_message(result);
        assert_eq!(code, "invalid-config");
        assert!(message.contains("config.kdl:3:"), "the error names the line: {message}");
        assert!(message.contains("input.touchpad.tap-button-map"), "{message}");
        assert!(
            message.contains("one of default, left-right-middle, left-middle-right"),
            "{message}"
        );
    }

    #[test]
    fn a_bad_value_is_refused_at_the_place_it_was_written() {
        let (result, _) = validate_text("bad-value", "monitors {\n    global-scale 7\n}\n");
        let (code, message) = refusal_message(result);
        assert_eq!(code, "invalid-config");
        assert!(message.contains("config.kdl:2:"), "{message}");
        assert!(message.contains("monitors.global-scale"), "{message}");
    }

    #[test]
    fn a_syntax_error_is_refused_at_the_place_it_was_written() {
        let (result, _) = validate_text("syntax", "monitors {\n    global-scale 2\n");
        let (code, message) = refusal_message(result);
        assert_eq!(code, "invalid-config");
        assert!(message.contains("config.kdl:"), "{message}");
    }

    #[test]
    fn a_problem_in_an_included_file_names_that_file() {
        let dir = std::env::temp_dir().join(format!("gnoblinctl-validate-{}-include", std::process::id()));
        std::fs::create_dir_all(dir.join("conf.d")).expect("a scratch directory");
        std::fs::write(
            dir.join("config.kdl"),
            "monitors {\n    global-scale 2\n}\ninclude \"conf.d/*.kdl\"\n",
        )
        .expect("config");
        std::fs::write(dir.join("conf.d/10-fine.kdl"), "compositor {\n    debug true\n}\n").expect("a valid include");
        std::fs::write(dir.join("conf.d/20-bad.kdl"), "\nmonitors {\n    global-scale 9\n}\n").expect("a bad include");
        let mut out = Vec::new();
        let result = validate(Some(&dir.join("config.kdl")), SessionReport::default(), false, &mut out);
        let _ = std::fs::remove_dir_all(&dir);
        let (code, message) = refusal_message(result);
        assert_eq!(code, "invalid-config");
        assert!(
            message.contains("20-bad.kdl:3:"),
            "the included file and line: {message}"
        );
    }

    #[test]
    fn a_turned_output_section_is_valid_and_a_half_position_is_refused_where_it_was_written() {
        let (result, out) = validate_text(
            "transform",
            "output \"DP-1\" {\n    scale 1.5\n    transform \"rotate-90\"\n}\n",
        );
        assert_eq!(
            result.expect("every backend turns an output, so the document is valid"),
            0
        );
        assert!(
            !out.contains("warning: "),
            "a turn is no longer refused, so nothing warns: {out}"
        );

        let (result, _) = validate_text("half-position", "output \"DP-1\" {\n    position x=10\n}\n");
        let (code, message) = refusal_message(result);
        assert_eq!(code, "invalid-config");
        assert!(message.contains("config.kdl:2:"), "{message}");
        assert!(message.contains("output.DP-1.position"), "{message}");
    }

    /// `hdr true` under the software renderer is a warning at the place it was written, and the file is still valid; under
    /// a GPU renderer it is the session's to judge, so nothing warns.
    #[test]
    fn hdr_under_the_software_renderer_warns_where_it_was_written() {
        let (result, out) = validate_text(
            "hdr-software",
            "compositor {\n    renderer \"software\"\n}\noutput \"DP-1\" {\n    hdr true\n    sdr-white-nits 250\n}\n",
        );
        assert_eq!(result.expect("valid"), 0, "{out}");
        let warning = out
            .lines()
            .find(|line| line.starts_with("warning: "))
            .unwrap_or_else(|| panic!("a warning: {out}"));
        assert!(warning.contains("config.kdl:5:"), "{warning}");
        assert!(warning.contains("output \"DP-1\""), "{warning}");
        assert!(warning.contains("composes every output in SDR"), "{warning}");

        let (result, out) = validate_text(
            "hdr-gles",
            "compositor {\n    renderer \"gles\"\n}\noutput \"DP-1\" {\n    hdr true\n}\n",
        );
        assert_eq!(result.expect("valid"), 0, "{out}");
        assert!(!out.contains("warning: "), "{out}");
    }

    /// What the running session refused is warned of when its own file is checked, and not for a file named on the command
    /// line, which the session does not read.
    #[test]
    fn the_sessions_hdr_refusals_are_warned_of_for_its_own_file_only() {
        let refusal = hdr_refusal(
            "DP-1",
            "output 1 cannot be driven in HDR10: the monitor's EDID has no HDR static metadata block; it stays in SDR",
        );
        let dir = std::env::temp_dir().join(format!("gnoblinctl-validate-{}-hdr-session", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, "output \"DP-1\" {\n    hdr true\n}\n").expect("a config");
        let session = || SessionReport {
            file: Some(path.clone()),
            refusals: vec![refusal.clone()],
        };
        let mut out = Vec::new();
        assert_eq!(validate(None, session(), false, &mut out).expect("valid"), 0);
        let text = String::from_utf8(out).expect("UTF-8 output");
        assert!(text.contains(&refusal), "{text}");
        assert!(text.contains("HDR static metadata block"), "{text}");
        let mut out = Vec::new();
        assert_eq!(validate(None, session(), true, &mut out).expect("valid"), 0);
        let json: Json = serde_json::from_slice(&out).expect("JSON output");
        assert_eq!(
            json["warnings"],
            json!([refusal.strip_prefix("warning: ").expect("a warning")])
        );
        let mut out = Vec::new();
        assert_eq!(validate(Some(&path), session(), false, &mut out).expect("valid"), 0);
        let text = String::from_utf8(out).expect("UTF-8 output");
        assert!(!text.contains("warning: "), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no FILE the user's config.kdl in the config directory is read; one that is not there is valid, and says so.
    #[test]
    fn no_file_checks_the_config_directorys_config_kdl() {
        let dir = std::env::temp_dir().join(format!("gnoblinctl-validate-{}-default", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let mut out = Vec::new();
        let result = validate_in(None, Some(dir.join("config.kdl")), &[], false, &mut out);
        assert_eq!(result.expect("an absent config.kdl is valid"), 0);
        let text = String::from_utf8(out).expect("UTF-8 output");
        assert!(text.starts_with("valid\nnote: there is no "), "{text}");
        assert!(text.contains("built-in configuration"), "{text}");

        std::fs::write(dir.join("config.kdl"), "monitors {\n    global-scale 7\n}\n").expect("a bad config");
        let mut out = Vec::new();
        let result = validate_in(None, Some(dir.join("config.kdl")), &[], false, &mut out);
        let (code, message) = refusal_message(result);
        assert_eq!(code, "invalid-config");
        assert!(message.contains("config.kdl:2:"), "{message}");

        std::fs::write(dir.join("config.kdl"), "monitors {\n    global-scale 2\n}\n").expect("a good config");
        let mut out = Vec::new();
        let result = validate_in(None, Some(dir.join("config.kdl")), &[], true, &mut out);
        assert_eq!(result.expect("a valid config.kdl"), 0);
        let json: Json = serde_json::from_slice(&out).expect("JSON output");
        assert_eq!(json["valid"], json!(true));
        assert_eq!(json["warnings"], json!([]));
        assert!(
            json["file"].as_str().is_some_and(|file| file.ends_with("config.kdl")),
            "{json}"
        );
        let _ = std::fs::remove_dir_all(&dir);

        let mut out = Vec::new();
        let (code, _) = refusal_message(validate_in(None, None, &[], false, &mut out));
        assert_eq!(code, "no-config-dir");
    }

    /// A `config.kdl` that is a symlink to nothing is the file, and is read (and refused) rather than reported absent.
    #[test]
    fn a_dangling_config_kdl_symlink_is_the_file_and_is_refused() {
        let dir = std::env::temp_dir().join(format!("gnoblinctl-validate-{}-dangling", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        std::os::unix::fs::symlink(dir.join("nowhere.kdl"), dir.join("config.kdl")).expect("a dangling link");
        let mut out = Vec::new();
        let result = validate_in(None, Some(dir.join("config.kdl")), &[], false, &mut out);
        let text = String::from_utf8(out).expect("UTF-8 output");
        assert!(!text.contains("there is no"), "the link is the file: {text}");
        assert!(result.is_err(), "the file cannot be read, which is an error: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only a `config.kdl` that is not there is absent; one that cannot be looked at (its directory is a file) is an error.
    #[test]
    fn a_config_kdl_that_cannot_be_looked_at_is_refused_not_reported_absent() {
        let dir = std::env::temp_dir().join(format!("gnoblinctl-validate-{}-notadir", std::process::id()));
        let _ = std::fs::remove_file(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::write(&dir, "not a directory").expect("a file where the directory should be");
        let mut out = Vec::new();
        let result = validate_in(None, Some(dir.join("config.kdl")), &[], false, &mut out);
        let text = String::from_utf8(out).expect("UTF-8 output");
        assert!(!text.contains("there is no"), "not reported absent: {text}");
        let (code, message) = refusal_message(result);
        assert_eq!(code, "io");
        assert!(message.contains("cannot read"), "{message}");
        let _ = std::fs::remove_file(&dir);
    }

    /// `validate` names the file the user gave; a missing one is refused, not reported valid.
    #[test]
    fn a_missing_file_is_refused_not_reported_valid() {
        let path = std::env::temp_dir().join(format!("gnoblinctl-validate-{}-absent.kdl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut out = Vec::new();
        let Err(Failure::Refusal { code, message }) = validate(Some(&path), SessionReport::default(), false, &mut out)
        else {
            panic!("a missing file is refused");
        };
        assert_eq!(code, "io");
        assert!(message.contains("cannot read"), "{message}");
        assert!(out.is_empty(), "nothing is printed as valid");
    }

    #[test]
    fn an_absent_lock_is_unavailable_not_unlocked() {
        let report = StatusReport {
            revision: 7,
            lock_available: false,
            lock_state: None,
        };
        assert_eq!(
            report.json(),
            json!({"state": "running", "revision": 7, "lock_available": false, "lock_state": null})
        );
        assert!(report.text().contains("lock      unavailable"), "{}", report.text());
    }
}
