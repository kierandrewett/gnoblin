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

use gnoblin_config::{Config, Report, Store, Value, kdl};
use gnoblin_kdl::{Options, WatchSet};

use crate::startup::DocumentHome;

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
    /// Where the last accepted document is kept when there is no `config.kdl`.
    shell_home: Option<DocumentHome>,
    /// The last-good store of the session, when it has one: a `config.kdl` that appears in a session that kept nothing for a
    /// shell is filed in it.
    store: Option<Store>,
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
            shell_home: None,
            store: None,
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

    /// Whether the file is there now. A symlink to nothing is the file: reading it says what is wrong.
    pub(crate) fn exists(&self) -> bool {
        std::fs::symlink_metadata(&self.path).is_ok()
    }

    /// Where the last accepted document is kept when there is no `config.kdl`: what the shell that runs is filed under.
    pub(crate) fn shell_home(&self) -> Option<&DocumentHome> {
        self.shell_home.as_ref()
    }

    /// Forgets the accepted document: the file is gone.
    pub(crate) fn forget(&mut self) {
        self.accepted = None;
    }

    /// Says where the last accepted document is kept when there is no `config.kdl`, so that deleting the file puts it back.
    #[must_use]
    pub fn with_shell_home(mut self, home: Option<DocumentHome>) -> Self {
        self.shell_home = home;
        self
    }

    /// Says which last-good store the session keeps its documents in, for a `config.kdl` that appears later.
    #[must_use]
    pub fn with_store(mut self, store: Option<Store>) -> Self {
        self.store = store;
        self
    }

    /// The session's last-good store.
    pub(crate) fn store(&self) -> Option<&Store> {
        self.store.as_ref()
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

    /// Reads the file as [`ConfigSource::read`] does, and says whether it was there (see [`ConfigSource::exists`]). `None`
    /// when the name stood for another file after the read than before it: the file was deleted, written again or created
    /// while it was read, so the read may be of either, and the caller reads again.
    ///
    /// The file is held open through the read, so the inode it had cannot be given to a file written under its name in the
    /// meantime: however quickly an editor deletes the file and writes it again, the two are told apart.
    pub(crate) fn read_steady(&self, previous: Option<&Value>) -> Option<(bool, Result<Reading, String>, WatchSet)> {
        let held = std::fs::File::open(&self.path).ok();
        let before = self.sighting(held.as_ref());
        let (read, watch) = self.read(previous);
        let after = self.sighting(None);
        (before == after).then_some((before.0, read, watch))
    }

    /// Whether the name is there, and the device and inode of the file it opens to: `held`'s, when it was opened.
    fn sighting(&self, held: Option<&std::fs::File>) -> (bool, Option<(u64, u64)>) {
        use std::os::unix::fs::MetadataExt as _;
        let file = held.map_or_else(|| std::fs::metadata(&self.path), std::fs::File::metadata);
        (
            self.exists(),
            file.ok().map(|metadata| (metadata.dev(), metadata.ino())),
        )
    }

    /// The file, its directory, its canonical path and the target of a symlink it is, are always watched, even when the read
    /// could not get as far as saying so. A directory that does not exist yet is watched through the nearest one that does,
    /// so creating it, and then the file, is seen.
    fn watch_the_root(&self, watch: &mut WatchSet) {
        watch.add_file(&self.path);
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

    /// A `config.kdl` holding `text` in a fresh directory, and the source that reads it.
    fn source_of(text: &str) -> (tempfile::TempDir, ConfigSource) {
        let directory = tempfile::tempdir().expect("a directory");
        std::fs::write(directory.path().join("config.kdl"), text).expect("the file");
        let options = Options {
            home: Some(directory.path().to_path_buf()),
            ..Options::default()
        };
        let source = ConfigSource::new(directory.path().join("config.kdl"), options);
        (directory, source)
    }

    const BAD_MOUSE: &str =
        "input {\n    mouse {\n        speed \"fast\"\n    }\n}\nkeyring {\n    enabled #false\n}\n";

    #[test]
    fn a_section_with_a_problem_is_dropped_at_login_and_the_rest_is_used() {
        let (_directory, source) = source_of(BAD_MOUSE);
        let (read, _) = source.read(None);
        let reading = read.expect("a document");
        let json = reading.config.document_json();
        assert!(json.contains("keyring"), "{json}");
        assert!(!json.contains("speed"), "{json}");
        assert!(
            reading.notes.iter().any(|note| note.contains("config.kdl:3:")),
            "the problem names its place: {:?}",
            reading.notes
        );
    }

    #[test]
    fn at_a_reload_the_section_with_a_problem_keeps_the_value_it_had() {
        let (_directory, source) = source_of(BAD_MOUSE);
        let previous = config(r#"{"input":{"mouse":{"speed":0.5}}}"#);
        let (read, _) = source.read(Some(previous.document()));
        let reading = read.expect("a document");
        let json = reading.config.document_json();
        assert!(json.contains(r#""speed":0.5"#), "{json}");
        assert!(json.contains("keyring"), "{json}");
        assert!(
            reading.notes.iter().any(|note| note.contains("keeps the value")),
            "{:?}",
            reading.notes
        );
    }

    #[test]
    fn a_syntax_error_is_no_document_and_the_files_are_still_watched() {
        let (directory, source) = source_of("include \"conf.d/*.kdl\"\ninput {\n");
        let (read, watch) = source.read(None);
        let message = read.expect_err("no document");
        assert!(message.starts_with("error: config.kdl:"), "{message}");
        assert!(watch.files.contains(&directory.path().join("config.kdl")));
        assert!(watch.directories.iter().any(|known| known.path == directory.path()));
    }

    #[test]
    fn a_missing_file_is_watched_for_its_creation() {
        let directory = tempfile::tempdir().expect("a directory");
        let source = ConfigSource::new(directory.path().join("config.kdl"), Options::default());
        assert!(!source.exists());
        let (read, watch) = source.read(None);
        assert!(read.is_err());
        assert!(watch.files.contains(&directory.path().join("config.kdl")));
        assert!(watch.directories.iter().any(|known| known.path == directory.path()));
    }

    #[test]
    fn a_dangling_symlink_is_the_file() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("config.kdl");
        std::os::unix::fs::symlink(directory.path().join("nowhere.kdl"), &path).expect("a dangling link");
        let source = ConfigSource::new(path, Options::default());
        assert!(
            source.exists(),
            "the loader says what is wrong with it; falling through to a shell would hide it"
        );
    }

    #[test]
    fn a_missing_directory_is_watched_through_the_nearest_one_that_exists() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join(".config/gnoblin/config.kdl");
        let source = ConfigSource::new(file.clone(), Options::default());
        let (_, watch) = source.read(None);
        assert!(watch.files.contains(&file));
        assert!(watch.directories.iter().any(|known| known.path == directory.path()));
    }

    /// A read of a `config.kdl` that includes a named pipe, with `edit` done while the read waits in the pipe (after it read
    /// `config.kdl` itself): what [`ConfigSource::read_steady`] says, as whether the file was there and whether it read.
    fn read_across(edit: impl FnOnce(&std::path::Path)) -> Option<(bool, bool)> {
        use std::sync::mpsc;
        use std::time::Duration;
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("config.kdl");
        let pipe = directory.path().join("pipe.kdl");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("mkfifo runs");
        assert!(made.success(), "mkfifo");
        std::fs::write(&file, "include \"pipe.kdl\"\ncursor {\n    size 24\n}\n").expect("the file");
        let source = ConfigSource::new(
            file.clone(),
            Options {
                home: Some(directory.path().to_path_buf()),
                ..Options::default()
            },
        );
        let (read, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = read.send(
                source
                    .read_steady(None)
                    .map(|(exists, reading, _)| (exists, reading.is_ok())),
            );
        });
        // Opening the pipe for writing waits until the read has it open; a read that never gets there fails the test after
        // the timeout instead of hanging it.
        let (opened, writer) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = opened.send(std::fs::OpenOptions::new().write(true).open(&pipe));
        });
        let writer = writer
            .recv_timeout(Duration::from_secs(10))
            .expect("the read reaches the pipe")
            .expect("the pipe opens");
        edit(&file);
        drop(writer);
        outcome.recv_timeout(Duration::from_secs(10)).expect("the read ends")
    }

    #[test]
    fn a_file_deleted_and_written_again_during_a_read_is_read_again() {
        let outcome = read_across(|file| {
            std::fs::remove_file(file).expect("delete the file");
            std::fs::write(file, "cursor {\n    size 48\n}\n").expect("write it again");
            // The name is there before the read and after it: whether it exists cannot tell the two files apart.
            assert!(file.exists());
        });
        assert_eq!(outcome, None, "the read may be of either file");
    }

    #[test]
    fn a_file_deleted_during_a_read_is_read_again() {
        let outcome = read_across(|file| std::fs::remove_file(file).expect("delete the file"));
        assert_eq!(outcome, None, "the read was of a file that is gone");
    }

    #[test]
    fn a_file_left_alone_during_a_read_is_a_steady_read() {
        assert_eq!(read_across(|_| {}), Some((true, true)));
    }
}
