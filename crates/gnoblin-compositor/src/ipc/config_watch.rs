//! The files `config.kdl` reads, watched for a live reload.
//!
//! The watch set `gnoblin-kdl` produces names every file the document read (or asked for and did not find), the glob of every
//! `include` with one, and the directories to watch: every directory on the way to each file and each glob's directory, through
//! every symlink, and every directory a glob went into ([`WatchSet`]). Each is watched by itself, without recursion. Watching
//! directories, not files, is what makes an atomic save work: an editor that writes a temporary file and renames it over
//! `config.kdl` replaces the inode a file watch would be holding. Watching each directory on the way, rather than one directory
//! recursively, is what sees a directory above a symlink's target replaced, and a file below a directory that cannot be listed.
//!
//! The directories that hold what the document reads (a file's directory, the nearest directory that exists where a file or
//! directory is still to come, the directory that holds a symlink on the way, each directory a glob reads) are watched for their
//! entries: a file made, written, removed or renamed. A directory that only lies on the way to those (the runtime directory above
//! the directory of a session's configuration, the home directory above `.config`) is watched for its own removal or move: what
//! changes the entry that leads on is that entry's own removal or move, which the watch below it sees ([`WatchSet::needs_entries`]).
//! So the files other programs make and write in a busy directory far above the configuration cost nothing, and neither does opening
//! or reading a file or listing a directory: the kernel is asked for changes only. The watches are entries on the process's one file
//! watcher thread ([`gnoblin_plugin_host::dirwatch`]), beside the plugins' file watches.
//!
//! Two directories of the set may be one directory by two names (a symlinked configuration directory, `link -> .`, `conf.d` and
//! `conf.d/sub/..`). The operating system keeps one watch per directory and reports every event under one name, so each
//! directory is watched once, by its canonical path, and an event is mapped back to every name the set has for the directory
//! before it is compared with the set.
//!
//! The watcher tells the dispatcher that something that may matter changed, and nothing more: the dispatcher waits for the
//! burst to go quiet ([`DEBOUNCE`]), then reads everything again, which also re-resolves every symlink and glob, and the watch
//! set of that read replaces this one ([`ConfigWatcher::update`]). A directory made where a glob reads, or moved there with its
//! files, is such a change, so it is watched from the next read on; a file written into it before that watch is placed makes
//! no event, so a read that reached a new directory is made again once the directory is watched ([`settle`]). Events about
//! files the document does not read are dropped here, so a drop-in directory that holds editor junk does not cost a reload.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use gnoblin_kdl::WatchSet;
use gnoblin_plugin_host::dirwatch::{Listener, Notice, Scope, Subscription};

use super::server::IpcEvent;
#[cfg(test)]
use crate::config_source::Between;
use crate::config_source::{ConfigSource, Reading};
use crate::log;

/// How long the files stay quiet before a change is read. A save is several events (a temporary file, a rename, a chmod),
/// and an editor may write twice; one read follows the burst.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(150);

/// A watcher over the directories of a [`WatchSet`], on the process's one file watcher thread.
pub(crate) struct ConfigWatcher {
    subscription: Subscription,
    /// What an event is compared with, shared with the listener.
    watched: Arc<Mutex<Watched>>,
    /// The directories being watched now, by canonical path, each with the directory it was when its watch was placed.
    directories: HashMap<PathBuf, Option<DirectoryIdentity>>,
    /// The directories already reported as unwatchable: every reload places the watches again, and one report a session
    /// says it.
    reported: HashSet<PathBuf>,
}

/// What the watcher thread does with a notice: tells the dispatcher when a path of the set changed.
struct Tell {
    watched: Arc<Mutex<Watched>>,
    events: Sender<IpcEvent>,
}

impl Listener for Tell {
    fn notice(&mut self, notice: Notice, _now: Instant) {
        let relevant = match notice {
            Notice::Changed(path) => self
                .watched
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .concerns(&path),
            // The watcher lost events, so any of them may have mattered.
            Notice::Rescan => true,
        };
        if relevant {
            let _ = self.events.send(IpcEvent::ConfigChanged);
        }
    }
}

/// Which directory a path names: its device, inode number and birth time. A directory removed and made again at the same
/// path is another one, and the kernel dropped the watch of the old one with it. The number alone does not tell them apart:
/// a filesystem that hands a freed inode number straight back (ext4, XFS) can give `rm -r conf.d && mkdir conf.d` the old
/// directory's number, but not its birth time. A filesystem that records no birth time leaves the device and number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirectoryIdentity {
    device: u64,
    inode: u64,
    born: Option<SystemTime>,
}

fn identity(directory: &Path) -> Option<DirectoryIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::metadata(directory).ok()?;
    Some(DirectoryIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        born: metadata.created().ok(),
    })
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
            .map(|directory| (directory.clone(), canonical(directory)))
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

    /// The directories to watch, by canonical path, and how: for what is in them where the set needs their entries under any
    /// name of the directory, and for the directory itself where it is only on the way.
    fn wanted(&self) -> HashMap<PathBuf, Scope> {
        let mut wanted: HashMap<PathBuf, Scope> = HashMap::new();
        for (written, canonical) in &self.names {
            let scope = if self.set.needs_entries(written) {
                Scope::Entries
            } else {
                Scope::Itself
            };
            let slot = wanted.entry(canonical.clone()).or_insert(scope);
            if scope == Scope::Entries {
                *slot = Scope::Entries;
            }
        }
        wanted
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
        let tell = Tell {
            watched: Arc::clone(&shared),
            events,
        };
        let subscription = match Subscription::new(|_| tell) {
            Ok(subscription) => subscription,
            Err(error) => {
                log::warn!(area = "config", %error, "the configuration files cannot be watched, so edits are read only on `config reload`");
                return None;
            }
        };
        let mut this = Self {
            subscription,
            watched: shared,
            directories: HashMap::new(),
            reported: HashSet::new(),
        };
        this.update(set);
        Some(this)
    }

    /// Points the watcher at the directories of `set`, which a read of the files replaced: each directory once, by its
    /// canonical path, without recursion. Says whether a directory is watched now that was not before: a new path, or a
    /// directory made again at a path already watched.
    ///
    /// A directory that holds a file the set reads, or where one will appear, is watched for its entries (a file made, written,
    /// removed or renamed). The directories above those are only on the way: each is watched for its own removal or move,
    /// because a change of the entry that leads on is that entry's own removal or move, seen by the watch below. So a busy
    /// directory far above the configuration (the runtime directory, the home directory) does not wake the watcher.
    pub(crate) fn update(&mut self, set: &WatchSet) -> bool {
        let watched = Watched::new(set);
        let wanted = watched.wanted();
        *self.watched.lock().unwrap_or_else(PoisonError::into_inner) = watched;
        let gone: Vec<PathBuf> = self
            .directories
            .keys()
            .filter(|known| !wanted.contains_key(*known))
            .cloned()
            .collect();
        for gone in gone {
            // A directory that was deleted is already unwatched by the kernel.
            self.subscription.unwatch(&gone);
            self.directories.remove(&gone);
        }
        let mut gained = false;
        let mut failed = Vec::new();
        for (path, scope) in &wanted {
            // A watch that already exists is replaced, which is how a directory that was removed and made again is watched
            // again. The directory is told apart from the one watched before by its identity, taken once the watch is placed.
            match self.subscription.watch(path, *scope) {
                Ok(()) => {
                    let now = identity(path);
                    if self.directories.insert(path.clone(), now) != Some(now) {
                        gained = true;
                    }
                }
                Err(error) => {
                    // Whatever was watched at this path before is not watched now, so a later watch of it is a gain.
                    self.directories.remove(path);
                    if !self.reported.contains(path) {
                        log::warn!(area = "config", directory = %path.display(), %error, "a configuration directory cannot be watched; this is reported once a session");
                        self.reported.insert(path.clone());
                    }
                    failed.push(path);
                }
            }
        }
        // A directory that cannot be watched cannot report its own removal or move: the directory above it is watched for its
        // entries instead, which is what saw it before the directories on the way were told apart.
        for path in failed {
            if let Some(parent) = path.parent()
                && wanted.get(parent) == Some(&Scope::Itself)
                && self.directories.contains_key(parent)
            {
                let _ = self.subscription.watch(parent, Scope::Entries);
            }
        }
        gained
    }
}

/// What a steady read of `config.kdl` says: whether the file was there, the reading, and its watch set
/// ([`ConfigSource::read_steady`]).
pub(crate) type Steady = (bool, Result<Reading, String>, WatchSet);

/// How many times a read is made again because its watch set reached a directory the watcher did not watch yet.
const SETTLE_PASSES: usize = 3;

/// Installs the watch set of `read`, a steady read of `source`, and closes the gap between the read's walk and the watch.
///
/// A file written into a directory the read found new, after the walk and before the directory's watch is placed, makes no
/// event: nothing watched that directory yet. That is a new path, or a directory removed and made again at a path watched
/// before (`rm -r conf.d && mkdir conf.d`), whose old watch went with the old directory. So when the set reached a directory
/// that was not watched, the files are read again with the watch in place, and that read is the answer when it differs
/// from the one before. A directory that keeps changing stops this after [`SETTLE_PASSES`] reads; its next change is an
/// event like any other. With no watcher there is nothing to close and `read` is the answer.
pub(crate) fn settle(source: &ConfigSource, watcher: Option<&mut ConfigWatcher>, mut read: Steady) -> Steady {
    let Some(watcher) = watcher else {
        return read;
    };
    for _ in 0..SETTLE_PASSES {
        #[cfg(test)]
        source.pause_at(Between::ReadAndWatch);
        if !watcher.update(&read.2) {
            return read;
        }
        // A file replaced during this read is a change the watcher sees, and that change is read again.
        let Some(again) = source.read_steady(source.accepted()) else {
            return read;
        };
        if same(&again, &read) {
            return read;
        }
        read = again;
    }
    watcher.update(&read.2);
    read
}

/// Whether two reads came to the same thing: the same files, directories and document, or the same refusal.
fn same(one: &Steady, other: &Steady) -> bool {
    let readings = match (&one.1, &other.1) {
        (Ok(one), Ok(other)) => one.config.document() == other.config.document() && one.notes == other.notes,
        (Err(one), Err(other)) => one == other,
        _ => false,
    };
    one.0 == other.0 && readings && one.2.files == other.2.files && one.2.directories == other.2.directories
}

/// Whether a change at `path` can change the document ([`WatchSet::concerns`]).
///
/// The operating system names one directory once, whatever it was watched as (`dir` and `dir/sub/..` are one watch), so an event
/// may carry either spelling; the path is asked about as it came and with each `name/..` taken out.
fn concerns(set: &WatchSet, path: &Path) -> bool {
    set.concerns(path) || {
        let plain = gnoblin_kdl::lexically(path);
        plain != path && set.concerns(&plain)
    }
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

    use super::*;

    /// A set that watches `directories` and reads `file`.
    fn set_of(directories: &[&Path], file: &Path) -> WatchSet {
        let mut set = WatchSet::default();
        set.files = vec![file.to_path_buf()];
        set.directories = directories.iter().map(|directory| directory.to_path_buf()).collect();
        set
    }

    #[test]
    fn a_directory_that_leaves_the_set_is_no_longer_watched() {
        let directory = tempfile::tempdir().expect("a directory");
        let child = directory.path().join("conf.d");
        fs::create_dir(&child).expect("the child");
        let file = child.join("10-a.kdl");
        let (events, received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &set_of(&[directory.path(), &child], &file)).expect("a watcher");
        fs::write(&file, "a\n").expect("the file");
        received
            .recv_timeout(Duration::from_secs(5))
            .expect("the child's watch sees a file in it");
        // The include went away: the parent is still watched, the child no longer.
        watcher.update(&set_of(&[directory.path()], &file));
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

    /// `conf.d` and `conf.d/sub/..` are one directory: one watch, kept while either name is in the set, and gone once neither is.
    #[test]
    fn a_directory_watched_by_two_names_is_one_watch_kept_while_one_name_needs_it() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir_all(root.join("conf.d/sub")).expect("the subdirectory");
        let top = root.join("conf.d/top.kdl");
        let (by_name, by_dot_dot) = (root.join("conf.d"), root.join("conf.d/sub/.."));
        let (events, received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &set_of(&[&by_name, &by_dot_dot], &top)).expect("a watcher");
        quiet(&received);
        fs::write(&top, "a\n").expect("the file");
        sees(&received, "a file in the directory watched by two names");

        watcher.update(&set_of(&[&by_dot_dot], &top));
        quiet(&received);
        fs::write(&top, "b\n").expect("the file again");
        sees(&received, "a file in the directory still watched by one name");

        watcher.update(&set_of(&[root], &top));
        quiet(&received);
        fs::write(&top, "c\n").expect("the file once more");
        assert!(
            received.recv_timeout(Duration::from_millis(500)).is_err(),
            "the directory is no longer watched"
        );
    }

    /// `include "conf.d/**/*.kdl"` beside an explicit include under a hidden directory that can be searched but not listed: the
    /// deep glob skips the hidden directory, and nothing below it can be found by listing, so the explicit file's directory has
    /// to be watched by its own name.
    #[test]
    fn a_file_below_a_directory_that_cannot_be_listed_is_watched_by_its_own_directory() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        let private = root.join("conf.d/.private");
        let settings = private.join("known/settings.kdl");
        fs::create_dir_all(settings.parent().expect("a parent")).expect("the directories");
        fs::write(&settings, "a 1\n").expect("the settings");
        fs::write(root.join("conf.d/10-a.kdl"), "b 1\n").expect("a drop-in");
        let main = root.join("config.kdl");
        fs::write(
            &main,
            "include \"conf.d/**/*.kdl\"\ninclude \"conf.d/.private/known/settings.kdl\"\n",
        )
        .expect("the file");
        // Searchable, so the file opens by its name; not listable, so nothing finds `known` by listing `.private`.
        fs::set_permissions(&private, fs::Permissions::from_mode(0o311)).expect("permissions");
        if fs::read_dir(&private).is_ok() {
            // Running as root: permissions do not stop the listing, so there is nothing to check.
            fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).expect("permissions");
            return;
        }
        let set = read(&main, root);
        let (events, received) = mpsc::channel();
        let _watcher = ConfigWatcher::start(events, &set).expect("a watcher");
        quiet(&received);
        fs::write(&settings, "a 2\n").expect("the settings are edited");
        let seen = received.recv_timeout(Duration::from_secs(5)).is_ok();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).expect("permissions");
        assert!(seen, "an edit of the explicitly included file is not seen");
    }

    /// `conf.d -> /outside/profiles/work`: the directory `profiles` is renamed and another `profiles/work` made. Neither the
    /// link nor the old `work` moved within its own directory, so only a watch on the directories above the target sees it.
    #[test]
    fn replacing_a_directory_above_a_symlinks_target_is_seen() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir_all(root.join("outside/profiles/work")).expect("the profile");
        fs::write(root.join("outside/profiles/work/10-a.kdl"), "a 1\n").expect("a drop-in");
        fs::create_dir_all(root.join("cfg")).expect("the configuration directory");
        std::os::unix::fs::symlink(root.join("outside/profiles/work"), root.join("cfg/conf.d")).expect("the link");
        let main = root.join("cfg/config.kdl");
        fs::write(&main, "include \"conf.d/*.kdl\"\n").expect("the file");
        let (events, received) = mpsc::channel();
        let _watcher = ConfigWatcher::start(events, &read(&main, root)).expect("a watcher");
        quiet(&received);
        fs::rename(root.join("outside/profiles"), root.join("outside/old")).expect("the profiles move away");
        fs::create_dir_all(root.join("outside/profiles/work")).expect("another profile");
        fs::write(root.join("outside/profiles/work/10-a.kdl"), "a 2\n").expect("another drop-in");
        sees(&received, "the replaced profiles directory");
    }

    /// `root/run/session/config.kdl`: `root` and `root/run` are only on the way. What is made, written and removed in them is no
    /// event: a directory like `/run/user/1000` has other programs' files coming and going all day.
    #[test]
    fn an_entry_made_in_a_directory_only_on_the_way_is_no_event() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir_all(root.join("run/session")).expect("the session directory");
        let main = root.join("run/session/config.kdl");
        fs::write(&main, "a 1\n").expect("the file");
        let set = read(&main, root);
        assert!(!set.needs_entries(&root.join("run")), "`run` is only on the way");
        let (events, received) = mpsc::channel();
        let _watcher = ConfigWatcher::start(events, &set).expect("a watcher");
        quiet(&received);
        for way in [root.join("run"), root.to_path_buf()] {
            fs::write(way.join("unrelated"), "x\n").expect("a file made");
            fs::write(way.join("unrelated"), "y\n").expect("a file written");
            fs::create_dir(way.join("pulse")).expect("a directory made");
            fs::remove_file(way.join("unrelated")).expect("a file removed");
            fs::remove_dir(way.join("pulse")).expect("a directory removed");
        }
        assert!(
            received.recv_timeout(Duration::from_millis(600)).is_err(),
            "nothing the document reads changed"
        );
        fs::write(&main, "a 2\n").expect("the file is edited");
        sees(&received, "an edit of the file");
    }

    /// The same layout: a directory on the way moves, and that is an event though nothing watches its parent's entries. The reload
    /// it asks for finds the file gone and watches the nearest directory that exists for entries, so a directory made where the old
    /// one was is seen too.
    #[test]
    fn a_directory_on_the_way_that_moves_is_seen_and_the_one_made_in_its_place_after_the_reload() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir_all(root.join("run/session")).expect("the session directory");
        let main = root.join("run/session/config.kdl");
        fs::write(&main, "a 1\n").expect("the file");
        let (events, received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &read(&main, root)).expect("a watcher");
        quiet(&received);
        fs::rename(root.join("run"), root.join("old")).expect("`run` moves away");
        sees(&received, "the move of a directory on the way");
        quiet(&received);
        // The reload the event asks for: the file is gone, so the directory where it will appear is the one watched for entries
        // (the compositor adds the main file to every set it reads).
        let mut set = read(&main, root);
        set.add_file(&main);
        watcher.update(&set);
        quiet(&received);
        fs::create_dir_all(root.join("run/session")).expect("another `run` made");
        sees(&received, "the directory made where the old one was");
        quiet(&received);
        fs::remove_dir_all(root.join("old")).expect("the old directory is removed");
        // Removing the moved directory is nothing the document reads.
        assert!(received.recv_timeout(Duration::from_millis(600)).is_err());
    }

    /// A directory that already holds files, moved in where a deep glob reads: one event for the directory, none for its files.
    #[test]
    fn a_populated_directory_moved_under_a_deep_glob_is_seen() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path();
        fs::create_dir_all(root.join("conf.d")).expect("the drop-in directory");
        fs::create_dir_all(root.join("staging/nested/deep")).expect("the staging directory");
        fs::write(root.join("staging/nested/deep/x.kdl"), "a 1\n").expect("a file in it");
        let main = root.join("config.kdl");
        fs::write(&main, "include \"conf.d/**/*.kdl\"\n").expect("the file");
        let (events, received) = mpsc::channel();
        let _watcher = ConfigWatcher::start(events, &read(&main, root)).expect("a watcher");
        quiet(&received);
        fs::rename(root.join("staging/nested"), root.join("conf.d/nested")).expect("the directory moves in");
        sees(&received, "the populated directory");
    }

    /// A directory made where a deep glob reads is reloaded; a file written into it after the reload's walk and before the
    /// directory's watch is placed makes no event, so the reload itself has to read it.
    #[test]
    fn a_file_written_into_a_new_directory_before_its_watch_is_placed_is_read_by_that_reload() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path().to_path_buf();
        fs::create_dir_all(root.join("conf.d")).expect("the drop-in directory");
        let main = root.join("config.kdl");
        fs::write(&main, "include \"conf.d/**/*.kdl\"\n").expect("the file");
        let options = gnoblin_kdl::Options {
            home: Some(root.clone()),
            ..gnoblin_kdl::Options::default()
        };
        let source = ConfigSource::new(main, options).with_pause(|path: &Path, moment: Between| {
            let file = path.with_file_name("conf.d/new/10-cursor.kdl");
            if moment == Between::ReadAndWatch && !file.exists() {
                fs::write(&file, "cursor {\n    size 48\n}\n").expect("the drop-in");
            }
        });
        let (events, received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &source.read(None).1).expect("a watcher");
        quiet(&received);
        fs::create_dir(root.join("conf.d/new")).expect("the new directory");
        sees(&received, "the new directory");
        quiet(&received);

        // The reload that event asks for.
        let (sent, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let steady = source.read_steady(None).expect("a steady read");
            let (_, read, _) = settle(&source, Some(&mut watcher), steady);
            let _ = sent.send(read.map(|reading| reading.config.document_json()));
            // Keep the watcher until the events have been checked.
            std::thread::sleep(Duration::from_millis(500));
        });
        let json = outcome
            .recv_timeout(Duration::from_secs(10))
            .expect("the reload finishes")
            .expect("a document");
        assert!(
            received.recv_timeout(Duration::from_millis(300)).is_err(),
            "the drop-in made an event, so this does not test the gap"
        );
        assert!(
            json.contains(r#""size":48"#),
            "the drop-in written before its directory was watched is not read: {json}"
        );
    }

    /// `rm -r conf.d && mkdir conf.d`: the kernel dropped the watch of the old directory with it, and the new one has the same
    /// path. A file written into it after the reload's walk and before its watch is placed makes no event, so the reload itself
    /// has to read it, as for a new path.
    #[test]
    fn a_file_written_into_a_directory_made_again_at_the_same_path_before_its_watch_is_placed_is_read_by_that_reload() {
        let directory = tempfile::tempdir().expect("a directory");
        let root = directory.path().to_path_buf();
        fs::create_dir_all(root.join("conf.d")).expect("the drop-in directory");
        let main = root.join("config.kdl");
        fs::write(&main, "include \"conf.d/*.kdl\"\n").expect("the file");
        let options = gnoblin_kdl::Options {
            home: Some(root.clone()),
            ..gnoblin_kdl::Options::default()
        };
        let source = ConfigSource::new(main, options).with_pause(|path: &Path, moment: Between| {
            let file = path.with_file_name("conf.d/10-cursor.kdl");
            if moment == Between::ReadAndWatch && !file.exists() {
                fs::write(&file, "cursor {\n    size 48\n}\n").expect("the drop-in");
            }
        });
        let (events, received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &source.read(None).1).expect("a watcher");
        quiet(&received);
        fs::remove_dir_all(root.join("conf.d")).expect("the directory goes");
        fs::create_dir(root.join("conf.d")).expect("the directory is made again");
        sees(&received, "the directory made again");
        quiet(&received);

        // The reload that event asks for.
        let (sent, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let steady = source.read_steady(None).expect("a steady read");
            let (_, read, _) = settle(&source, Some(&mut watcher), steady);
            let _ = sent.send(read.map(|reading| reading.config.document_json()));
            // Keep the watcher until the events have been checked.
            std::thread::sleep(Duration::from_millis(500));
        });
        let json = outcome
            .recv_timeout(Duration::from_secs(10))
            .expect("the reload finishes")
            .expect("a document");
        assert!(
            received.recv_timeout(Duration::from_millis(300)).is_err(),
            "the drop-in made an event, so this does not test the gap"
        );
        assert!(
            json.contains(r#""size":48"#),
            "the drop-in written before the remade directory was watched is not read: {json}"
        );
    }

    /// A filesystem that hands a freed inode number straight back gives a directory made again at the same path the old
    /// one's device and number; only its birth time is its own. btrfs and tmpfs do not reuse numbers, so the reuse is
    /// simulated: the watcher's record of the old directory is given the new one's device and number and an earlier birth.
    #[test]
    fn a_directory_made_again_with_the_old_ones_inode_number_is_watched_anew() {
        let directory = tempfile::tempdir().expect("a directory");
        let child = directory.path().join("conf.d");
        fs::create_dir(&child).expect("the drop-in directory");
        let set = set_of(&[&child], &child.join("10-a.kdl"));
        let (events, _received) = mpsc::channel();
        let mut watcher = ConfigWatcher::start(events, &set).expect("a watcher");
        assert!(!watcher.update(&set), "the same directory watched again is nothing new");

        let path = canonical(&child);
        let now = identity(&path).expect("the directory's identity");
        let born = now
            .born
            .map_or(SystemTime::UNIX_EPOCH, |born| born - Duration::from_secs(1));
        let old = DirectoryIdentity {
            born: Some(born),
            ..now
        };
        watcher.directories.insert(path, Some(old));
        assert!(
            watcher.update(&set),
            "a directory with the old one's device and number and a later birth is a directory the watch is new to"
        );
    }

    /// Every reload puts the watches in place again; a directory that cannot be watched is reported the first time only.
    #[test]
    fn a_directory_that_cannot_be_watched_is_reported_once() {
        let directory = tempfile::tempdir().expect("a directory");
        let gone = directory.path().join("gone");
        let file = gone.join("10-a.kdl");
        let (events, _received) = mpsc::channel();
        let logged = gnoblin_log::event::capture::logged(|| {
            let mut watcher = ConfigWatcher::start(events, &set_of(&[&gone], &file)).expect("a watcher");
            watcher.update(&set_of(&[&gone], &file));
            watcher.update(&set_of(&[directory.path(), &gone], &file));
        });
        let reported: Vec<String> = logged
            .iter()
            .filter(|event| event.message.starts_with("a configuration directory cannot be watched"))
            .flat_map(|event| {
                event
                    .fields
                    .iter()
                    .filter(|(name, _)| name == "directory")
                    .map(|(_, value)| value.clone())
            })
            .collect();
        assert_eq!(reported, [gone.display().to_string()], "reported once, by its path");
    }
}
