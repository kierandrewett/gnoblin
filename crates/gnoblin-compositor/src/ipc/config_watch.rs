//! The files `config.kdl` reads, watched for a live reload.
//!
//! The watch set `gnoblin-kdl` produces names every file the document read (or asked for and did not find), the glob of every
//! `include` with one, and the directories to watch: the parent of each file, the nearest existing directory of each glob, and
//! the directory that holds each symlink on the way to one. Watching directories, not files, is what makes an atomic save
//! work: an editor that writes a temporary file and renames it over `config.kdl` replaces the inode a file watch would be
//! holding.
//!
//! Two directories of the set may be one directory by two names (a symlinked configuration directory, `link -> .`, `conf.d` and
//! `conf.d/sub/..`). The operating system keeps one watch per directory and reports every event under one name, so each
//! directory is watched once, by its canonical path (recursively if any of its names needs it), and an event is mapped back to
//! every name the set has for the directory before it is compared with the set. For the same reason a directory inside one
//! that is watched recursively (`conf.d/sub` beside `include "conf.d/**/*.kdl"`) gets no watch of its own: that watch would
//! replace the one the recursive watch put there, and the directories made in it later would not be followed.
//!
//! The watcher tells the dispatcher that something that may matter changed, and nothing more: the dispatcher waits for the
//! burst to go quiet ([`DEBOUNCE`]), then reads everything again, which also re-resolves every symlink, so a link pointed
//! elsewhere is followed from the next read on. Events about files the document does not read are dropped here, so a drop-in
//! directory that holds editor junk does not cost a reload.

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
    watched: Arc<Mutex<Watched>>,
    /// The directories being watched now, by canonical path, and whether each is watched recursively.
    directories: Vec<(PathBuf, bool)>,
}

/// The set, and each of its directories beside the canonical path it is watched by.
#[derive(Default)]
struct Watched {
    set: WatchSet,
    /// Each directory of the set as written, and its canonical path.
    names: Vec<(PathBuf, PathBuf)>,
}

impl Watched {
    fn new(set: &WatchSet) -> Self {
        let names = set
            .directories
            .iter()
            .map(|directory| (directory.path.clone(), canonical(&directory.path)))
            .collect();
        Self {
            set: set.clone(),
            names,
        }
    }

    /// Whether a change at `path`, as the watcher reports it (under the canonical path of a watched directory), can change
    /// the document: the path itself, or the path under any name the set has for that directory.
    fn concerns(&self, path: &Path) -> bool {
        concerns(&self.set, path)
            || self.names.iter().any(|(written, canonical)| {
                written != canonical
                    && path
                        .strip_prefix(canonical)
                        .is_ok_and(|rest| concerns(&self.set, &written.join(rest)))
            })
    }
}

/// The directory a watch is placed on: the canonical path, or the path with each `name/..` taken out when it cannot be
/// resolved (it was removed since the read).
fn canonical(directory: &Path) -> PathBuf {
    std::fs::canonicalize(directory).unwrap_or_else(|_| gnoblin_kdl::lexically(directory))
}

impl ConfigWatcher {
    /// A watcher that sends [`IpcEvent::ConfigChanged`] to `events` when a file of the set may have changed, or `None` (and a
    /// log line) when the operating system's watcher cannot be started: the session then reloads only when asked.
    pub(crate) fn start(events: Sender<IpcEvent>, set: &WatchSet) -> Option<Self> {
        let shared = Arc::new(Mutex::new(Watched::default()));
        let seen = Arc::clone(&shared);
        let watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let relevant = match result {
                Ok(event) => {
                    if matches!(event.kind, EventKind::Access(_)) {
                        return;
                    }
                    let watched = seen.lock().unwrap_or_else(PoisonError::into_inner);
                    event.paths.iter().any(|path| watched.concerns(path))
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
            watched: shared,
            directories: Vec::new(),
        };
        this.update(set);
        Some(this)
    }

    /// Points the watcher at the directories of `set`, which a read of the files replaced: each directory once, by its
    /// canonical path, recursively when any name the set has for it is, and none that a recursive watch already covers.
    pub(crate) fn update(&mut self, set: &WatchSet) {
        let watched = Watched::new(set);
        let mut wanted: Vec<(PathBuf, bool)> = Vec::new();
        for (directory, (_, canonical)) in set.directories.iter().zip(&watched.names) {
            match wanted.iter_mut().find(|(known, _)| known == canonical) {
                Some(known) => known.1 |= directory.recursive,
                None => wanted.push((canonical.clone(), directory.recursive)),
            }
        }
        let recursive: Vec<PathBuf> = wanted
            .iter()
            .filter(|(_, recursive)| *recursive)
            .map(|(path, _)| path.clone())
            .collect();
        wanted.retain(|(path, _)| !recursive.iter().any(|root| path != root && path.starts_with(root)));
        *self.watched.lock().unwrap_or_else(PoisonError::into_inner) = watched;
        for gone in self
            .directories
            .iter()
            .filter(|(known, was_recursive)| {
                // A directory that stops being watched, or stops being watched recursively, gives up its watches: watching it
                // again without recursion would leave the watches of its children behind.
                !wanted
                    .iter()
                    .any(|(path, recursive)| path == known && (*recursive || !was_recursive))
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
            // A watch that already exists is replaced, which is how a directory becomes recursive, and how one that was
            // removed and made again is watched again.
            match self.watcher.watch(&path, mode) {
                Ok(()) => {
                    if let Some(known) = self.directories.iter_mut().find(|(known, _)| *known == path) {
                        known.1 = recursive;
                    } else {
                        self.directories.push((path, recursive));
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

    /// The set a read of `main` gives, with `root` as the home directory.
    fn read(main: &Path, root: &Path) -> WatchSet {
        let options = gnoblin_kdl::Options {
            home: Some(root.to_path_buf()),
            ..gnoblin_kdl::Options::default()
        };
        gnoblin_kdl::load(main, &options).watch
    }

    /// Waits until the events the watch itself caused have gone by.
    fn quiet(received: &mpsc::Receiver<IpcEvent>) {
        while received.recv_timeout(Duration::from_millis(300)).is_ok() {}
    }

    #[track_caller]
    fn sees(received: &mpsc::Receiver<IpcEvent>, what: &str) {
        assert!(
            received.recv_timeout(Duration::from_secs(5)).is_ok(),
            "{what} is not seen"
        );
    }

    /// `~/.config/gnoblin -> ~/dotfiles/gnoblin`: the configuration directory is watched by both names, and a drop-in
    /// directory created in it is reported under one of them.
    #[test]
    fn a_drop_in_directory_created_in_a_symlinked_configuration_directory_is_seen() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir(root.join("dotfiles")).expect("the real directory");
        std::os::unix::fs::symlink(root.join("dotfiles"), root.join("gnoblin")).expect("the link");
        let main = root.join("gnoblin/config.kdl");
        fs::write(&main, "include \"conf.d/*.kdl\"\n").expect("the file");
        let (events, received) = mpsc::channel();
        let _watcher = ConfigWatcher::start(events, &read(&main, root)).expect("a watcher");
        quiet(&received);
        fs::create_dir(root.join("dotfiles/conf.d")).expect("the drop-in directory");
        sees(&received, "the new drop-in directory");
    }

    /// `link -> .`: the directory of `config.kdl` is also the directory of `link/x.kdl`.
    #[test]
    fn an_include_through_a_link_to_its_own_directory_still_reports_the_main_file() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        std::os::unix::fs::symlink(".", root.join("link")).expect("the link");
        let main = root.join("config.kdl");
        fs::write(&main, "include \"link/x.kdl\" optional=#true\n").expect("the file");
        let (events, received) = mpsc::channel();
        let _watcher = ConfigWatcher::start(events, &read(&main, root)).expect("a watcher");
        quiet(&received);
        fs::write(&main, "include \"link/x.kdl\" optional=#true\n// edited\n").expect("the file is edited");
        sees(&received, "an edit of the main file");
    }

    /// `conf.d` and `conf.d/sub/..` are one directory: watched recursively while one name needs it, and not once no name does.
    #[test]
    fn a_directory_watched_by_two_names_is_one_watch_that_is_recursive_while_one_name_needs_it() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir_all(root.join("conf.d/sub")).expect("the subdirectory");
        fs::create_dir_all(root.join("conf.d/deep")).expect("the deep directory");
        let deep = root.join("conf.d/deep/a.kdl");
        let top = root.join("conf.d/top.kdl");
        let set = |recursive: bool| WatchSet {
            files: vec![deep.clone(), top.clone()],
            directories: vec![
                WatchDirectory {
                    path: root.join("conf.d"),
                    recursive,
                },
                WatchDirectory {
                    path: root.join("conf.d/sub/.."),
                    recursive: false,
                },
            ],
            ..WatchSet::default()
        };
        let (events, received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &set(true)).expect("a watcher");
        quiet(&received);
        fs::write(&deep, "a\n").expect("the deep file");
        sees(&received, "a file in a subdirectory of the recursive watch");

        watcher.update(&set(false));
        quiet(&received);
        fs::write(&deep, "b\n").expect("the deep file again");
        assert!(
            received.recv_timeout(Duration::from_millis(500)).is_err(),
            "the subdirectory is no longer watched"
        );
        fs::write(&top, "c\n").expect("the top file");
        sees(&received, "a file in the directory itself");
    }
}
