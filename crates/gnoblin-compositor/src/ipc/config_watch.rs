//! The files `config.kdl` reads, watched for a live reload.
//!
//! The watch set `gnoblin-kdl` produces names every file the document read (or asked for and did not find), the glob of every
//! `include` with one, and the directories to watch: the parent of each file and the nearest existing directory of each glob.
//! Watching directories, not files, is what makes an atomic save work: an editor that writes a temporary file and renames it
//! over `config.kdl` replaces the inode a file watch would be holding.
//!
//! The watcher tells the dispatcher that something that may matter changed, and nothing more: the dispatcher waits for the
//! burst to go quiet ([`DEBOUNCE`]), then reads everything again. Events about files the document does not read are dropped
//! here, so a drop-in directory that holds editor junk does not cost a reload.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gnoblin_kdl::WatchSet;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

use super::server::IpcEvent;
use crate::log;

/// How long the files stay quiet before a change is read. A save is several events (a temporary file, a rename, a chmod),
/// and an editor may write twice; one read follows the burst.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(150);

/// A watcher over the directories of a [`WatchSet`].
pub(crate) struct ConfigWatcher {
    watcher: RecommendedWatcher,
    /// What an event is compared with, shared with the callback.
    set: Arc<Mutex<WatchSet>>,
    /// The directories being watched now, and whether each is watched recursively.
    directories: Vec<(PathBuf, bool)>,
}

impl ConfigWatcher {
    /// A watcher that sends [`IpcEvent::ConfigChanged`] to `events` when a file of the set may have changed, or `None` (and a
    /// log line) when the operating system's watcher cannot be started: the session then reloads only when asked.
    pub(crate) fn start(events: Sender<IpcEvent>, set: &WatchSet) -> Option<Self> {
        let shared = Arc::new(Mutex::new(set.clone()));
        let seen = Arc::clone(&shared);
        let watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let relevant = match result {
                Ok(event) => {
                    if matches!(event.kind, EventKind::Access(_)) {
                        return;
                    }
                    let set = seen.lock().unwrap_or_else(PoisonError::into_inner);
                    event.paths.iter().any(|path| concerns(&set, path))
                }
                // The backend lost events, so any of them may have mattered.
                Err(_) => true,
            };
            if relevant {
                let _ = events.send(IpcEvent::ConfigChanged);
            }
        });
        let watcher = match watcher {
            Ok(watcher) => watcher,
            Err(error) => {
                log::warn!(area = "config", %error, "the configuration files cannot be watched, so edits are read only on `config reload`");
                return None;
            }
        };
        let mut this = Self {
            watcher,
            set: shared,
            directories: Vec::new(),
        };
        this.update(set);
        Some(this)
    }

    /// Points the watcher at the directories of `set`, which a read of the files replaced.
    pub(crate) fn update(&mut self, set: &WatchSet) {
        *self.set.lock().unwrap_or_else(PoisonError::into_inner) = set.clone();
        let wanted: Vec<(&Path, bool)> = set
            .directories
            .iter()
            .map(|directory| (directory.path.as_path(), directory.recursive))
            .collect();
        for gone in self
            .directories
            .iter()
            .filter(|(known, was_recursive)| {
                // A directory that stops being watched, or stops being watched recursively, gives up its watches: watching it
                // again without recursion would leave the watches of its children behind.
                !wanted
                    .iter()
                    .any(|(path, recursive)| *path == known.as_path() && (*recursive || !was_recursive))
            })
            .cloned()
            .collect::<Vec<_>>()
        {
            // A directory that was deleted is already unwatched by the kernel.
            let _ = self.watcher.unwatch(&gone.0);
            self.directories.retain(|known| *known != gone);
        }
        for (path, recursive) in wanted {
            let mode = if recursive {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            };
            // A watch that already exists is replaced, which is how a directory becomes recursive.
            match self.watcher.watch(path, mode) {
                Ok(()) => {
                    if let Some(known) = self.directories.iter_mut().find(|(known, _)| known == path) {
                        known.1 = recursive;
                    } else {
                        self.directories.push((path.to_path_buf(), recursive));
                    }
                }
                Err(error) => {
                    log::warn!(area = "config", directory = %path.display(), %error, "a configuration directory cannot be watched");
                }
            }
        }
    }
}

/// Whether a change at `path` can change the document: it is a file the document reads, matches a glob it includes, or is a
/// directory on the way to one (a drop-in directory created after the file was read).
///
/// The operating system names one directory once, whatever it was watched as (`dir` and `dir/sub/..` are one watch), so an event
/// may carry either spelling; the path is asked about as it came and with each `name/..` taken out.
fn concerns(set: &WatchSet, path: &Path) -> bool {
    concerns_as_written(set, path) || {
        let plain = gnoblin_kdl::lexically(path);
        plain != path && concerns_as_written(set, &plain)
    }
}

fn concerns_as_written(set: &WatchSet, path: &Path) -> bool {
    if set.concerns(path) {
        return true;
    }
    set.globs.iter().any(|glob| {
        let base = glob.base();
        base.starts_with(path) || gnoblin_kdl::lexically(&base).starts_with(path)
    }) || set.files.iter().any(|file| file.starts_with(path) && file != path)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gnoblin_kdl::{Options, load};

    use super::*;

    fn set_of(directory: &Path, text: &str) -> WatchSet {
        fs::write(directory.join("config.kdl"), text).expect("the file");
        let options = Options {
            home: Some(directory.to_path_buf()),
            ..Options::default()
        };
        load(&directory.join("config.kdl"), &options).watch
    }

    #[test]
    fn the_file_a_glob_will_match_and_the_directory_it_will_live_in_concern_the_document() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        let set = set_of(root, "include \"conf.d/*.kdl\"\n");
        assert!(concerns(&set, &root.join("config.kdl")));
        assert!(
            concerns(&set, &root.join("conf.d")),
            "creating the drop-in directory counts"
        );
        assert!(concerns(&set, &root.join("conf.d/10-a.kdl")));
        assert!(!concerns(&set, &root.join("conf.d/10-a.kdl~")));
        assert!(!concerns(&set, &root.join("other.kdl")));
    }

    #[test]
    fn a_file_that_does_not_exist_yet_but_is_included_concerns_the_document() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        let set = set_of(root, "include \"later.kdl\" optional=#true\n");
        assert!(concerns(&set, &root.join("later.kdl")));
    }
}

#[cfg(test)]
mod watch_tests {
    use std::fs;
    use std::sync::mpsc;

    use gnoblin_kdl::WatchDirectory;

    use super::*;

    /// A set that watches `directory` and reads `file`.
    fn set_of(directory: &Path, recursive: bool, file: &Path) -> WatchSet {
        WatchSet {
            files: vec![file.to_path_buf()],
            directories: vec![WatchDirectory {
                path: directory.to_path_buf(),
                recursive,
            }],
            ..WatchSet::default()
        }
    }

    #[test]
    fn a_directory_that_stops_being_watched_recursively_gives_up_its_children() {
        let directory = tempfile::tempdir().expect("a directory");
        let child = directory.path().join("conf.d");
        fs::create_dir(&child).expect("the child");
        let file = child.join("10-a.kdl");
        let (events, received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &set_of(directory.path(), true, &file)).expect("a watcher");
        fs::write(&file, "a\n").expect("the file");
        received
            .recv_timeout(Duration::from_secs(5))
            .expect("the recursive watch sees a file in the child");
        // The glob went away: the parent is watched without recursion, and the child's watch must go with it.
        watcher.update(&set_of(directory.path(), false, &file));
        while received.recv_timeout(Duration::from_millis(300)).is_ok() {}
        fs::write(&file, "b\n").expect("the file is written again");
        assert!(
            received.recv_timeout(Duration::from_millis(500)).is_err(),
            "the child is no longer watched"
        );
    }

    /// `sub/..` and its parent are one directory to the operating system: the watch of the one must not take the name of the
    /// other, or the events of the main file would be reported under a path the document does not read.
    #[test]
    fn a_directory_reached_by_a_dot_dot_and_by_its_own_name_still_reports_the_main_file() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir(root.join("sub")).expect("the subdirectory");
        let main = root.join("config.kdl");
        fs::write(&main, "include \"sub/../extra.kdl\" optional=#true\n").expect("the file");
        let options = gnoblin_kdl::Options {
            home: Some(root.to_path_buf()),
            ..gnoblin_kdl::Options::default()
        };
        let set = gnoblin_kdl::load(&main, &options).watch;
        let (events, received) = mpsc::channel();
        let _watcher = ConfigWatcher::start(events, &set).expect("a watcher");
        fs::write(&main, "include \"sub/../extra.kdl\" optional=#true\n// edited\n").expect("the file is edited");
        received
            .recv_timeout(Duration::from_secs(5))
            .expect("an edit of the main file is seen");
    }
}
