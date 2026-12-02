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
    /// The directories being watched now.
    directories: Vec<PathBuf>,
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
            .filter(|known| !wanted.iter().any(|(path, _)| path == known))
            .cloned()
            .collect::<Vec<_>>()
        {
            // A directory that was deleted is already unwatched by the kernel.
            let _ = self.watcher.unwatch(&gone);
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
                    if !self.directories.iter().any(|known| known == path) {
                        self.directories.push(path.to_path_buf());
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
fn concerns(set: &WatchSet, path: &Path) -> bool {
    if set.concerns(path) {
        return true;
    }
    set.globs.iter().any(|glob| glob.base().starts_with(path))
        || set.files.iter().any(|file| file.starts_with(path) && file != path)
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
