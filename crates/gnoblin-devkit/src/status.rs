//! The session's configuration and plugins, as the stats overlay shows them.
//!
//! A [`StatusWatch`] reads them over the IPC every [`POLL`] while the overlay is shown, and answers a new
//! [`SessionStatus`] only when something in it changed:
//!
//! - the file the session reads its configuration from: the `session` object's `config_file`
//!   ([`DevkitLink::config_file`]);
//! - the revision of the configuration in force (`config.current`, [`DevkitLink::revision`]), and when the devkit saw it
//!   change, which is within a [`POLL`] of the session committing it. The revision in force when the devkit came has no
//!   time: the session does not say when it committed one;
//! - the file's problems: its errors and warnings, read with the session's own reader as `gnoblinctl config validate`
//!   reads it ([`check`]). A file that leaves no document is refused by the session, which keeps the revision in force;
//!   a section that does not validate is a problem only, and keeps its last accepted value while the rest applies. The
//!   file is read again only when the revision changes or a path the read depends on changed on disk: a file it read or
//!   an include named (one that is missing may appear), or a directory the session's own reload watches;
//! - every plugin with its state (`plugin.list`, [`DevkitLink::plugins`]), sorted into [`PluginState`]s.
//!
//! A value that cannot be read is `None`, and the overlay leaves its line out.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use gnoblin_client::wire::PluginRow;

use crate::link::DevkitLink;

/// How often the status is read while the overlay is shown.
pub const POLL: Duration = Duration::from_secs(1);

/// What reading the configuration file found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Problems {
    /// Its errors and warnings, one each as `gnoblinctl config validate` lists them.
    pub count: usize,
    /// Whether the files leave no document (a syntax error, a missing include, an unreadable file, a section that cannot
    /// be lowered): the session refuses the file and keeps the revision in force. A section that does not validate is not
    /// that: the session keeps that section's last accepted value and applies the rest.
    pub refused: bool,
}

/// How many of a file's problems [`check`] keeps as [`Note`]s.
pub const NOTES: usize = 3;

/// One problem of the configuration, short: where it was written (`config.kdl:12`, empty when the message names no
/// place) and the first line of what is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub place: String,
    pub text: String,
}

impl Note {
    /// A message as `gnoblinctl config validate` writes it (`warning: FILE:LINE:COLUMN: text`), short: no severity, no
    /// column, the first line only.
    #[must_use]
    pub fn of(message: &str) -> Self {
        let first = message.lines().next().unwrap_or_default();
        let body = ["error: ", "warning: "]
            .iter()
            .find_map(|severity| first.strip_prefix(severity))
            .unwrap_or(first);
        if let Some((place, text)) = body.split_once(": ") {
            let mut parts = place.rsplitn(3, ':');
            if let (Some(column), Some(line), Some(file)) = (parts.next(), parts.next(), parts.next())
                && column.parse::<u32>().is_ok()
                && line.parse::<u32>().is_ok()
            {
                return Self {
                    place: format!("{file}:{line}"),
                    text: text.to_owned(),
                };
            }
        }
        Self {
            place: String::new(),
            text: body.to_owned(),
        }
    }
}

/// The problems of the configuration file at `path`, read with its includes as the session reads it; the first
/// [`NOTES`] of them as [`Note`]s; and the paths a change of which can change them: `path`, every file an include names
/// (read or missing) and every directory the session's reload watches ([`gnoblin_kdl::WatchSet`]). `None` when there is
/// no file at `path`: the session then runs on the built-in configuration, and there is nothing to read.
#[must_use]
pub fn check(path: &Path) -> Option<(Problems, Vec<Note>, Vec<PathBuf>)> {
    if std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        return None;
    }
    let document = gnoblin_config::kdl::read(path, &gnoblin_kdl::Options::default());
    let messages = document.messages();
    // The session's own read (`ConfigSource::read` in the compositor) keeps a validated document, or salvages one with the
    // sections that do not validate dropped; only when neither is there does it refuse the file.
    let refused = document.accepted().is_none() && document.salvage().is_none();
    let watch = &document.loaded.watch;
    let mut watched: Vec<PathBuf> = std::iter::once(path)
        .chain(document.loaded.files.iter().map(PathBuf::as_path))
        .chain(watch.files.iter().map(PathBuf::as_path))
        .chain(watch.directories.iter().map(PathBuf::as_path))
        .map(Path::to_path_buf)
        .collect();
    watched.sort();
    watched.dedup();
    Some((
        Problems {
            count: messages.len(),
            refused,
        },
        messages.iter().map(String::as_str).take(NOTES).map(Note::of).collect(),
        watched,
    ))
}

/// A path as it was on disk: its modification time and length (`None` when it could not be looked at). A directory's
/// modification time changes when an entry is made, removed or renamed in it.
type Stamp = (PathBuf, Option<(SystemTime, u64)>);

fn stamps(files: &[PathBuf]) -> Vec<Stamp> {
    files
        .iter()
        .map(|file| {
            let seen = std::fs::metadata(file)
                .ok()
                .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len())));
            (file.clone(), seen)
        })
        .collect()
}

/// A plugin's state, as the overlay sorts the states `plugin.list` reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginState {
    /// `running`.
    Loaded,
    /// `running`, with a reload of it waiting to run (the plugin host's status says `a reload is waiting`).
    Reloading,
    /// `disabled` (switched off in the configuration), or `stopped` (it asked to exit, and loads again when its block
    /// changes).
    Off,
    /// `failed`, `missing` (its file was not found), `degraded` (the callback budget retired it) or `crashed` (a program plugin's
    /// process ended, and it starts again after a back-off).
    Failed,
    /// A state this devkit does not know: shown as the session words it, counted in no group.
    Other,
}

impl PluginState {
    /// The state of `row`, and the word the overlay shows for it: `loaded`, `reloading` and `off` for the states of those
    /// names (`stopped` keeps its own word), else the session's own word.
    #[must_use]
    pub fn of(row: &PluginRow) -> (Self, &str) {
        match row.state.as_str() {
            "running" if row.status.lines().any(|fact| fact.starts_with("a reload is waiting")) => {
                (Self::Reloading, "reloading")
            }
            "running" => (Self::Loaded, "loaded"),
            "disabled" => (Self::Off, "off"),
            "stopped" => (Self::Off, "stopped"),
            word @ ("failed" | "missing" | "degraded" | "crashed") => (Self::Failed, word),
            word => (Self::Other, word),
        }
    }
}

/// The session's configuration and plugins, as the last read found them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionStatus {
    /// The file the session reads its configuration from.
    pub config: Option<PathBuf>,
    /// The revision of the configuration in force.
    pub revision: Option<u64>,
    /// When the devkit saw the revision change; `None` until it saw a change.
    pub reloaded: Option<Instant>,
    /// What reading the file found; `None` when there is no file.
    pub problems: Option<Problems>,
    /// The first [`NOTES`] problems.
    pub notes: Vec<Note>,
    /// Every plugin, in load order.
    pub plugins: Option<Vec<PluginRow>>,
}

/// One read of the session.
struct Reading {
    config: Option<PathBuf>,
    revision: Option<u64>,
    plugins: Option<Vec<PluginRow>>,
}

/// The file the problems were read from, the revision in force then, and the files that read opened as they were.
#[derive(Debug)]
struct Checked {
    path: PathBuf,
    revision: Option<u64>,
    stamps: Vec<Stamp>,
}

/// Reads the [`SessionStatus`] of one session while the overlay is shown. A new session needs a new watch.
#[derive(Debug, Default)]
pub struct StatusWatch {
    /// When the next read is due; `None` for at once.
    due: Option<Instant>,
    status: SessionStatus,
    checked: Option<Checked>,
    /// Whether the last status was answered since the watch was made or paused.
    answered: bool,
    /// Whether reads stopped for a while since the last one, so a revision that changed meanwhile changed at a time
    /// nobody saw.
    paused: bool,
}

impl StatusWatch {
    /// When the next read is due; `None` for at once.
    #[must_use]
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Stops reading until the next [`StatusWatch::poll`]: the overlay is hidden.
    pub fn pause(&mut self) {
        self.due = None;
        self.answered = false;
        self.paused = true;
    }

    /// Reads the session through `link` once [`POLL`] passed since the last read, and answers the status when it is the
    /// first read since the watch was made or paused, or something changed.
    pub fn poll(&mut self, link: &mut DevkitLink, now: Instant) -> Option<SessionStatus> {
        if self.due.is_some_and(|due| now < due) {
            return None;
        }
        self.due = Some(now + POLL);
        let reading = Reading {
            config: link.config_file(),
            revision: link.revision().ok().flatten(),
            plugins: link.plugins().ok(),
        };
        self.take(reading, now)
    }

    fn take(&mut self, reading: Reading, now: Instant) -> Option<SessionStatus> {
        let same_file = reading.config == self.status.config;
        let reloaded = match (self.status.revision, reading.revision) {
            _ if !same_file => None,
            (Some(before), Some(after)) if before != after => (!self.paused).then_some(now),
            _ => self.status.reloaded,
        };
        self.paused = false;
        let (problems, notes) = match &reading.config {
            None => {
                self.checked = None;
                (None, Vec::new())
            }
            Some(path) => {
                let current = self.checked.as_ref().is_some_and(|checked| {
                    checked.path == *path
                        && checked.revision == reading.revision
                        && checked.stamps == stamps(&Self::files(&checked.stamps))
                });
                if current {
                    (self.status.problems, self.status.notes.clone())
                } else {
                    let found = check(path);
                    let files = found
                        .as_ref()
                        .map_or_else(|| vec![path.clone()], |(_, _, files)| files.clone());
                    self.checked = Some(Checked {
                        path: path.clone(),
                        revision: reading.revision,
                        stamps: stamps(&files),
                    });
                    found.map_or((None, Vec::new()), |(problems, notes, _)| (Some(problems), notes))
                }
            }
        };
        let status = SessionStatus {
            config: reading.config,
            revision: reading.revision,
            reloaded,
            problems,
            notes,
            plugins: reading.plugins,
        };
        if self.answered && status == self.status {
            return None;
        }
        self.answered = true;
        self.status = status.clone();
        Some(status)
    }

    fn files(stamps: &[Stamp]) -> Vec<PathBuf> {
        stamps.iter().map(|(file, _)| file.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, state: &str, status: &str) -> PluginRow {
        PluginRow {
            name: name.to_owned(),
            state: state.to_owned(),
            status: status.to_owned(),
            ..PluginRow::default()
        }
    }

    #[test]
    fn each_reported_state_is_sorted_and_worded() {
        let cases = [
            (
                row("a", "running", "generation 1 is running\n"),
                PluginState::Loaded,
                "loaded",
            ),
            (
                row(
                    "b",
                    "running",
                    "generation 1 is running\na reload is waiting (files changed)\n",
                ),
                PluginState::Reloading,
                "reloading",
            ),
            (row("c", "disabled", ""), PluginState::Off, "off"),
            (row("d", "stopped", ""), PluginState::Off, "stopped"),
            (row("e", "failed", ""), PluginState::Failed, "failed"),
            (row("f", "missing", ""), PluginState::Failed, "missing"),
            (row("g", "degraded", ""), PluginState::Failed, "degraded"),
            (row("h", "sleeping", ""), PluginState::Other, "sleeping"),
        ];
        for (row, state, word) in &cases {
            assert_eq!(PluginState::of(row), (*state, *word), "{row:?}");
        }
    }

    #[test]
    fn a_files_errors_and_warnings_are_counted_and_no_document_refuses_it() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("config.kdl");
        assert_eq!(check(&path), None, "no file, nothing to read");

        std::fs::write(&path, "monitors {\n    global-scale 2\n}\n").expect("write");
        let (problems, notes, files) = check(&path).expect("a file");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            problems,
            Problems {
                count: 0,
                refused: false
            }
        );
        assert!(files.contains(&path), "{files:?}");

        // A near miss of a section's name is a warning: the section is dropped, the file is used.
        std::fs::write(&path, "compositr {\n}\n").expect("write");
        let (problems, notes, _) = check(&path).expect("a file");
        assert_eq!(
            problems,
            Problems {
                count: 1,
                refused: false
            }
        );
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].place, "config.kdl:1", "{notes:?}");
        assert!(notes[0].text.contains("did you mean `compositor`"), "{notes:?}");

        // A value out of range: an error, but the section is dropped and the rest is used.
        std::fs::write(&path, "monitors {\n    global-scale 9\n}\ncompositr {\n}\n").expect("write");
        let (problems, notes, _) = check(&path).expect("a file");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(
            problems,
            Problems {
                count: 2,
                refused: false
            },
            "the error and the warning; the session salvages the rest"
        );

        // A syntax error leaves no document.
        std::fs::write(&path, "monitors {\n    global-scale 2\n").expect("write");
        let (problems, _, _) = check(&path).expect("a file");
        assert!(problems.refused && problems.count >= 1, "{problems:?}");
    }

    #[test]
    fn an_included_file_is_one_of_the_files_read() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("config.kdl");
        std::fs::write(&path, "include \"more.kdl\"\n").expect("write");
        std::fs::write(dir.path().join("more.kdl"), "monitors {\n    global-scale 2\n").expect("write");
        let (problems, _, files) = check(&path).expect("a file");
        assert!(
            problems.refused,
            "the include's syntax error refuses the file: {problems:?}"
        );
        assert!(files.contains(&dir.path().join("more.kdl")), "{files:?}");
    }

    #[test]
    fn a_message_is_shortened_to_its_line_and_its_first_line() {
        assert_eq!(
            Note::of("warning: conf.d/20-bad.kdl:3:5: `x` is no core section\nmore words"),
            Note {
                place: "conf.d/20-bad.kdl:3".to_owned(),
                text: "`x` is no core section".to_owned(),
            }
        );
        assert_eq!(
            Note::of("error: cannot read /a/b: permission denied"),
            Note {
                place: String::new(),
                text: "cannot read /a/b: permission denied".to_owned(),
            },
            "a message with no place keeps its words"
        );
    }

    fn reading(config: Option<&Path>, revision: Option<u64>) -> Reading {
        Reading {
            config: config.map(Path::to_path_buf),
            revision,
            plugins: Some(vec![row("a", "running", "")]),
        }
    }

    #[test]
    fn a_revision_change_is_timed_when_seen_and_an_unchanged_status_is_not_answered_again() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("config.kdl");
        std::fs::write(&path, "monitors {\n    global-scale 2\n}\n").expect("write");
        let start = Instant::now();
        let mut watch = StatusWatch::default();

        let first = watch
            .take(reading(Some(&path), Some(3)), start)
            .expect("the first read");
        assert_eq!(first.revision, Some(3));
        assert_eq!(
            first.reloaded, None,
            "the revision in force when the devkit came has no time"
        );
        assert_eq!(first.problems.map(|problems| problems.count), Some(0));
        assert_eq!(first.config.as_deref(), Some(path.as_path()));

        assert_eq!(
            watch.take(reading(Some(&path), Some(3)), start + POLL),
            None,
            "nothing changed"
        );

        let later = start + POLL * 2;
        let changed = watch
            .take(reading(Some(&path), Some(4)), later)
            .expect("a new revision");
        assert_eq!((changed.revision, changed.reloaded), (Some(4), Some(later)));

        // The file changes: it is read again, even before the session commits anything.
        std::fs::write(&path, "compositr {\n}\n").expect("write");
        let edited = watch
            .take(reading(Some(&path), Some(4)), later + POLL)
            .expect("the edit is read");
        assert_eq!(edited.problems.map(|problems| problems.count), Some(1));
        assert_eq!(edited.reloaded, Some(later), "the time of the last revision stays");
    }

    #[test]
    fn an_include_that_appears_is_read_without_a_new_revision() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("devkit.kdl");
        std::fs::write(&path, "include \"config.kdl\" optional=true\n").expect("write");
        let start = Instant::now();
        let mut watch = StatusWatch::default();
        let first = watch
            .take(reading(Some(&path), Some(1)), start)
            .expect("the first read");
        assert_eq!(
            first.problems,
            Some(Problems {
                count: 1,
                refused: false
            }),
            "a missing optional include is a warning, as `gnoblinctl config validate` says"
        );
        std::fs::write(dir.path().join("config.kdl"), "").expect("write");
        let appeared = watch
            .take(reading(Some(&path), Some(1)), start + POLL)
            .expect("the include is read");
        assert_eq!(
            appeared.problems,
            Some(Problems {
                count: 0,
                refused: false
            })
        );
    }

    #[test]
    fn a_revision_that_changed_while_paused_or_in_another_session_has_no_time() {
        let start = Instant::now();
        let mut watch = StatusWatch::default();
        let path = Path::new("/nonexistent/gnoblin/config.kdl");
        assert!(watch.take(reading(Some(path), Some(3)), start).is_some());
        watch.pause();
        let resumed = watch
            .take(reading(Some(path), Some(5)), start + POLL)
            .expect("the first read after a pause is answered");
        assert_eq!((resumed.revision, resumed.reloaded), (Some(5), None));
        assert_eq!(resumed.problems, None, "no file, no problems line");

        let changed = watch
            .take(reading(Some(path), Some(6)), start + POLL * 2)
            .expect("changed");
        assert_eq!(changed.reloaded, Some(start + POLL * 2));
        let other = Path::new("/nonexistent/gnoblin/devkit.kdl");
        let moved = watch
            .take(reading(Some(other), Some(7)), start + POLL * 3)
            .expect("changed");
        assert_eq!(moved.reloaded, None, "another file is another configuration");
    }
}
