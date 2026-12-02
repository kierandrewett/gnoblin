//! `config.kdl` as a running session reads it.
//!
//! The session's configuration is the file `gnoblin_config::locate` names when it is `config.kdl`. [`ConfigSource`] is that
//! file for the compositor: it reads it with its includes (`gnoblin_config::kdl::read`), says what the read came to, and
//! keeps the set of files and directories a live reload must watch.
//!
//! # What a read does with a problem
//!
//! 1. **A problem before validation** (a syntax error, a missing include, an unreadable file, a section that cannot be lowered)
//!    is no document. At login the session starts from the last accepted document its last-good store keeps for this
//!    file, or from the defaults; at a reload the running configuration stays and the problem is the answer.
//! 2. **A section that does not validate** is dropped at login and the rest is used (`gnoblin_config::document::salvage`). At
//!    a reload the section keeps the value it had in the last accepted document, so a typo in one section does not put its
//!    settings back to their defaults while the session runs; a section that had no value is dropped.
//! 3. Warnings (a section no plugin owns, an optional include that is missing) are kept as notes and never stop a read.
//!
//! # Layering
//!
//! A shell can commit a document of its own (`config.commit`). The document the session applies is the shell's with every
//! top-level section of `config.kdl` laid over it: a section is the unit a merge replaces, so a section `config.kdl` names
//! is `config.kdl`'s whole, and a section it leaves out is the shell's. [`layer`] is that rule.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gnoblin_config::{Config, Report, Value, kdl};
use gnoblin_kdl::{Options, WatchSet};

/// Whether `path` names a `config.kdl`.
pub(crate) fn is_config_kdl(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == kdl::FILE_NAME)
}

/// The accepted contents of `config.kdl` and what the read had to say.
#[derive(Debug)]
pub(crate) struct Reading {
    /// The document `config.kdl` came to, by itself.
    pub(crate) config: Config,
    /// What the reader found worth saying, as `severity: place: text` lines: warnings, and the sections that held a problem.
    pub(crate) notes: Vec<String>,
}

/// The file a session reads its configuration from, and what its last read found to watch.
#[derive(Clone, Debug)]
pub struct ConfigSource {
    path: PathBuf,
    options: Options,
    /// The document the last read accepted, or `None` when none has been.
    accepted: Option<Value>,
    /// What the last read said a change to could change the document.
    watch: WatchSet,
}

impl ConfigSource {
    /// The configuration at `path`, with includes read as `options` say.
    #[must_use]
    pub fn new(path: PathBuf, options: Options) -> Self {
        Self {
            path,
            options,
            accepted: None,
            watch: WatchSet::default(),
        }
    }

    /// The `config.kdl` a session reads.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The document the last read accepted, or `None` when it accepted none.
    pub(crate) fn accepted(&self) -> Option<&Value> {
        self.accepted.as_ref()
    }

    /// What a live reload watches.
    pub(crate) fn watch(&self) -> &WatchSet {
        &self.watch
    }

    /// Records a read: what a change to the files can change, and the accepted document when there is one.
    pub(crate) fn record(&mut self, watch: WatchSet, accepted: Option<&Config>) {
        self.watch = watch;
        if let Some(config) = accepted {
            self.accepted = Some(config.document().clone());
        }
    }

    /// Reads the file and everything it includes.
    ///
    /// `previous` is the document the running session has accepted from this file, which a section that holds a problem keeps
    /// the value of; `None` at login, where such a section is dropped.
    ///
    /// The watch set comes back whatever the outcome, because a file that cannot be read now is the file whose repair has to
    /// be noticed.
    ///
    /// # Errors
    ///
    /// The errors that leave no document, one `error: place: text` line each.
    pub(crate) fn read(&self, previous: Option<&Value>) -> (Result<Reading, String>, WatchSet) {
        let document = kdl::read(&self.path, &self.options);
        let mut watch = document.loaded.watch.clone();
        self.watch_the_root(&mut watch);
        let messages = document.messages();
        if let Some(config) = document.accepted() {
            return (
                Ok(Reading {
                    config: config.clone(),
                    notes: warnings(&messages),
                }),
                watch,
            );
        }
        let Some(salvaged) = document.salvage() else {
            let errors: Vec<&str> = messages
                .iter()
                .filter(|message| message.starts_with("error:"))
                .map(String::as_str)
                .collect();
            return (Err(errors.join("\n")), watch);
        };
        let dropped = dropped_sections(&document.value, salvaged.config.document());
        let mut notes = messages;
        if let Some(previous) = previous {
            let mut value = salvaged.config.document().clone();
            let mut kept = Vec::new();
            if let (Value::Map(entries), Some(old)) = (&mut value, previous.as_table()) {
                for section in &dropped {
                    if let Some(old) = old.get(section) {
                        entries.insert(section.clone(), old.clone());
                        kept.push(section.clone());
                    }
                }
            }
            if let Ok(config) = Config::from_value(value) {
                for section in &kept {
                    notes.push(format!(
                        "warning: {}: `{section}` has a problem, so it keeps the value of the last accepted document",
                        self.path.display()
                    ));
                }
                return (Ok(Reading { config, notes }), watch);
            }
        }
        (
            Ok(Reading {
                config: salvaged.config,
                notes,
            }),
            watch,
        )
    }

    /// The file and its directory are always watched, even when the read could not get as far as saying so.
    fn watch_the_root(&self, watch: &mut WatchSet) {
        if !watch.files.contains(&self.path) {
            watch.files.push(self.path.clone());
        }
        if let Some(directory) = self.path.parent()
            && !watch.directories.iter().any(|known| known.path == directory)
        {
            watch.directories.push(gnoblin_kdl::WatchDirectory {
                path: directory.to_path_buf(),
                recursive: false,
            });
        }
    }
}

/// The `warning:` lines of a document's messages.
fn warnings(messages: &[String]) -> Vec<String> {
    messages
        .iter()
        .filter(|message| message.starts_with("warning:"))
        .cloned()
        .collect()
}

/// The top-level sections `lowered` has that `salvaged` does not: the ones salvage dropped.
fn dropped_sections(lowered: &Value, salvaged: &Value) -> Vec<String> {
    let (Some(lowered), Some(salvaged)) = (lowered.as_table(), salvaged.as_table()) else {
        return Vec::new();
    };
    lowered
        .keys()
        .filter(|section| !salvaged.contains_key(*section))
        .cloned()
        .collect()
}

/// The document a session applies: `shell`'s sections, with each section of `file` laid over them whole.
///
/// # Errors
///
/// The report of validation, when the layered document is refused.
pub(crate) fn layer(shell: Option<&Value>, file: Option<&Value>) -> Result<Config, Report> {
    let mut sections: BTreeMap<String, Value> = shell.and_then(Value::as_table).cloned().unwrap_or_default();
    if let Some(file) = file.and_then(Value::as_table) {
        for (name, value) in file {
            sections.insert(name.clone(), value.clone());
        }
    }
    Config::from_value(Value::Map(sections))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(json: &str) -> Config {
        Config::from_json_bytes(json.as_bytes()).expect("the document is valid")
    }

    #[test]
    fn a_section_of_the_file_replaces_the_shells_whole_and_the_rest_is_the_shells() {
        let shell = config(r#"{"cursor":{"theme":"Adwaita","size":32},"keyring":{"enabled":false}}"#);
        let file = config(r#"{"cursor":{"size":48}}"#);
        let layered = layer(Some(shell.document()), Some(file.document())).expect("valid");
        let cursor = layered.cursor.expect("the cursor section");
        assert_eq!(cursor.size, Some(48));
        assert_eq!(
            cursor.theme, None,
            "the section is the file's whole, not a merge of keys"
        );
        assert_eq!(layered.keyring.expect("the shell's section").enabled, Some(false));
    }

    #[test]
    fn with_no_shell_the_file_is_the_document_and_with_no_file_the_shell_is() {
        let file = config(r#"{"cursor":{"size":48}}"#);
        assert_eq!(
            layer(None, Some(file.document())).expect("valid").document(),
            file.document()
        );
        assert_eq!(
            layer(Some(file.document()), None).expect("valid").document(),
            file.document()
        );
        assert!(layer(None, None).expect("valid").is_empty());
    }

    #[test]
    fn only_a_file_named_config_kdl_is_one() {
        assert!(is_config_kdl(Path::new("/home/k/.config/gnoblin/config.kdl")));
        assert!(!is_config_kdl(Path::new("/home/k/.config/gnoblin/shell.ts")));
    }
}
