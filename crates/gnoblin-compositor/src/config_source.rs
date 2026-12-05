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
//! The plugin host commits one settings layer for every plugin (`config.commit`): what the plugins wrote to device and
//! compositor settings. The document the session applies is that layer with every top-level section of `config.kdl` laid
//! over it: a section is the unit a merge replaces, so a section `config.kdl` names is `config.kdl`'s whole, and a section
//! it leaves out is the plugin settings layer's. [`layer`] is that rule.
//!
//! The layer lasts from one login to the next. Each commit the session accepts keeps [`beneath`] of it (the plugin settings
//! layer without the sections `config.kdl` names) beside the last accepted document, and the next login lays the file over
//! that: a setting a plugin wrote is in force from the start, and a section deleted from the file is not brought back from
//! the last session.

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
    /// Where the plugin settings layer is kept when there is no `config.kdl`: one layer for every plugin, written by the
    /// plugin host (what plugins write to device and compositor settings); `config.kdl`'s sections lie over it.
    plugin_settings_home: Option<DocumentHome>,
    /// The plugin settings layer the session started with under the file: what the plugins wrote in earlier sessions, kept
    /// beside the last accepted document. A reload lays the file over it until the plugin host commits.
    plugin_settings: Option<Value>,
    /// The last-good store of the session, when it has one: a `config.kdl` that appears in a session that kept nothing for a
    /// plugin is filed in it.
    store: Option<Store>,
    /// Called between the steps of [`ConfigSource::read_steady`], so a test can change the file at a known moment of a read.
    #[cfg(test)]
    pause: Option<fn(&Path, Between)>,
}

/// The moments of a read a test can change the files at.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Between {
    /// After the first sighting, before the read.
    SightingAndRead,
    /// After the read, before the second sighting.
    ReadAndSighting,
    /// After a reload's read, before its watch set is installed (`ipc::config_watch::settle`).
    ReadAndWatch,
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
            plugin_settings_home: None,
            plugin_settings: None,
            store: None,
            #[cfg(test)]
            pause: None,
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

    /// Where the last accepted document is kept when there is no `config.kdl`: what the plugin that runs is filed under.
    pub(crate) fn plugin_settings_home(&self) -> Option<&DocumentHome> {
        self.plugin_settings_home.as_ref()
    }

    /// Forgets the accepted document: the file is gone.
    pub(crate) fn forget(&mut self) {
        self.accepted = None;
    }

    /// Says where the last accepted document is kept when there is no `config.kdl`, so that deleting the file puts it back.
    #[must_use]
    pub fn with_plugin_settings_home(mut self, home: Option<DocumentHome>) -> Self {
        self.plugin_settings_home = home;
        self
    }

    /// Says what plugin settings layer the session started with under the file.
    #[must_use]
    pub(crate) fn with_plugin_settings(mut self, settings: Option<Value>) -> Self {
        self.plugin_settings = settings;
        self
    }

    /// The plugin settings layer the session started with under the file, when one was kept.
    pub(crate) fn plugin_settings(&self) -> Option<&Value> {
        self.plugin_settings.as_ref()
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
        self.read_opened(previous, gnoblin_kdl::open(&self.path).as_ref())
    }

    /// [`ConfigSource::read`], with the file already opened by [`gnoblin_kdl::open`]: `config.kdl` is read through that
    /// descriptor, its includes by their names.
    fn read_opened(
        &self,
        previous: Option<&Value>,
        opened: Result<&std::fs::File, &std::io::Error>,
    ) -> (Result<Reading, String>, WatchSet) {
        let document = kdl::read_opened(&self.path, opened, &self.options);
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
    /// The file is opened once, without waiting (a named pipe or a device is refused, [`gnoblin_kdl::open`]), and the first
    /// sighting and the read are both of that descriptor, so the document is of the file the sighting saw even when another
    /// file stood under the name for a moment. It is held open until the second sighting, so the inode it had cannot be
    /// given to a file written under its name in the meantime: however quickly an editor deletes the file and writes it
    /// again, the two are told apart.
    pub(crate) fn read_steady(&self, previous: Option<&Value>) -> Option<(bool, Result<Reading, String>, WatchSet)> {
        let held = gnoblin_kdl::open(&self.path);
        let before = self.sighting(held.as_ref().ok());
        #[cfg(test)]
        self.pause_at(Between::SightingAndRead);
        let (read, watch) = self.read_opened(previous, held.as_ref());
        #[cfg(test)]
        self.pause_at(Between::ReadAndSighting);
        let after = self.sighting(None);
        (before == after).then_some((before.0, read, watch))
    }

    #[cfg(test)]
    pub(crate) fn pause_at(&self, moment: Between) {
        if let Some(pause) = self.pause {
            pause(&self.path, moment);
        }
    }

    /// Calls `pause` at each [`Between`] moment of a read.
    #[cfg(test)]
    pub(crate) fn with_pause(mut self, pause: fn(&Path, Between)) -> Self {
        self.pause = Some(pause);
        self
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

/// The document a session applies: `plugin`'s sections, with each section of `file` laid over them whole.
///
/// # Errors
///
/// The report of validation, when the layered document is refused.
pub(crate) fn layer(plugin: Option<&Value>, file: Option<&Value>) -> Result<Config, Report> {
    let mut sections: BTreeMap<String, Value> = plugin.and_then(Value::as_table).cloned().unwrap_or_default();
    if let Some(file) = file.and_then(Value::as_table) {
        for (name, value) in file {
            sections.insert(name.clone(), value.clone());
        }
    }
    Config::from_value(Value::Map(sections))
}

/// What of `plugin` lies under `file`: its sections that `file` does not name. The file's sections are the file's whole in the
/// layered document, so this is all of `plugin` that the document holds, and nothing of what the file said.
///
/// # Errors
///
/// The report of validation, when what is left is refused.
pub(crate) fn beneath(plugin: &Value, file: Option<&Value>) -> Result<Config, Report> {
    let mut sections: BTreeMap<String, Value> = plugin.as_table().cloned().unwrap_or_default();
    if let Some(file) = file.and_then(Value::as_table) {
        sections.retain(|name, _| !file.contains_key(name));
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
    fn a_section_of_the_file_replaces_the_plugins_whole_and_the_rest_is_the_plugins() {
        let plugin = config(r#"{"cursor":{"theme":"Adwaita","size":32},"keyring":{"enabled":false}}"#);
        let file = config(r#"{"cursor":{"size":48}}"#);
        let layered = layer(Some(plugin.document()), Some(file.document())).expect("valid");
        let cursor = layered.cursor.expect("the cursor section");
        assert_eq!(cursor.size, Some(48));
        assert_eq!(
            cursor.theme, None,
            "the section is the file's whole, not a merge of keys"
        );
        assert_eq!(layered.keyring.expect("the plugin's section").enabled, Some(false));
    }

    #[test]
    fn with_no_plugin_the_file_is_the_document_and_with_no_file_the_plugin_is() {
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
        assert!(watch.directories.iter().any(|known| known == directory.path()));
    }

    #[test]
    fn a_missing_file_is_watched_for_its_creation() {
        let directory = tempfile::tempdir().expect("a directory");
        let source = ConfigSource::new(directory.path().join("config.kdl"), Options::default());
        assert!(!source.exists());
        let (read, watch) = source.read(None);
        assert!(read.is_err());
        assert!(watch.files.contains(&directory.path().join("config.kdl")));
        assert!(watch.directories.iter().any(|known| known == directory.path()));
    }

    #[test]
    fn a_dangling_symlink_is_the_file() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("config.kdl");
        std::os::unix::fs::symlink(directory.path().join("nowhere.kdl"), &path).expect("a dangling link");
        let source = ConfigSource::new(path, Options::default());
        assert!(
            source.exists(),
            "the loader says what is wrong with it; falling through to a plugin would hide it"
        );
    }

    #[test]
    fn a_missing_directory_is_watched_through_the_nearest_one_that_exists() {
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join(".config/gnoblin/config.kdl");
        let source = ConfigSource::new(file.clone(), Options::default());
        let (_, watch) = source.read(None);
        assert!(watch.files.contains(&file));
        assert!(watch.directories.iter().any(|known| known == directory.path()));
    }

    /// A read of a `config.kdl` that `pause` may change at each moment of the read: what [`ConfigSource::read_steady`] says, as
    /// whether the file was there and whether it read.
    fn read_across(pause: fn(&Path, Between)) -> Option<(bool, bool)> {
        let (_directory, mut source) = source_of("cursor {\n    size 24\n}\n");
        source.pause = Some(pause);
        source
            .read_steady(None)
            .map(|(exists, reading, _)| (exists, reading.is_ok()))
    }

    #[test]
    fn a_file_deleted_and_written_again_during_a_read_is_read_again() {
        let outcome = read_across(|file: &Path, moment: Between| {
            if moment == Between::ReadAndSighting {
                std::fs::remove_file(file).expect("delete the file");
                std::fs::write(file, "cursor {\n    size 48\n}\n").expect("write it again");
                // The name is there before the read and after it: whether it exists cannot tell the two files apart.
                assert!(file.exists());
            }
        });
        assert_eq!(outcome, None, "the read may be of either file");
    }

    #[test]
    fn a_file_deleted_during_a_read_is_read_again() {
        let outcome = read_across(|file: &Path, moment: Between| {
            if moment == Between::ReadAndSighting {
                std::fs::remove_file(file).expect("delete the file");
            }
        });
        assert_eq!(outcome, None, "the read was of a file that is gone");
    }

    #[test]
    fn a_file_left_alone_during_a_read_is_a_steady_read() {
        assert_eq!(read_across(|_: &Path, _: Between| {}), Some((true, true)));
    }

    #[test]
    fn a_config_kdl_that_is_a_named_pipe_is_refused_without_waiting_for_a_writer() {
        use std::sync::mpsc;
        use std::time::Duration;
        let directory = tempfile::tempdir().expect("a directory");
        let file = directory.path().join("config.kdl");
        let made = std::process::Command::new("mkfifo")
            .arg(&file)
            .status()
            .expect("mkfifo runs");
        assert!(made.success(), "mkfifo");
        let source = ConfigSource::new(file, Options::default());
        let (sent, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sent.send(
                source
                    .read_steady(None)
                    .map(|(exists, reading, _)| (exists, reading.err())),
            );
        });
        // Nothing ever writes to the pipe: a read that opens it waits for ever, so the test fails at the timeout.
        let (exists, error) = outcome
            .recv_timeout(Duration::from_secs(10))
            .expect("the read does not wait for a writer")
            .expect("nothing changed during the read");
        assert!(exists);
        let error = error.expect("no document");
        assert!(
            error.contains("cannot read it: is a named pipe, not a regular file"),
            "{error}"
        );
    }

    #[test]
    fn a_file_swapped_out_and_back_while_it_is_read_is_read_as_the_file_both_sightings_saw() {
        let (_directory, mut source) = source_of("cursor {\n    size 24\n}\n");
        // Another file stands under the name only while the read reads; the file is back, the same inode, for the second
        // sighting, so the two sightings agree.
        source.pause = Some(|path: &Path, moment: Between| {
            let aside = path.with_extension("aside");
            match moment {
                Between::SightingAndRead => {
                    std::fs::rename(path, &aside).expect("move the file aside");
                    std::fs::write(path, "cursor {\n    size 48\n}\n").expect("another file under the name");
                }
                Between::ReadAndSighting => std::fs::rename(&aside, path).expect("put the file back"),
                Between::ReadAndWatch => {}
            }
        });
        let (exists, read, _) = source.read_steady(None).expect("both sightings saw the same file");
        assert!(exists);
        let json = read.expect("a document").config.document_json();
        assert!(
            json.contains(r#""size":24"#),
            "the document is of the file both sightings saw: {json}"
        );
    }
}
