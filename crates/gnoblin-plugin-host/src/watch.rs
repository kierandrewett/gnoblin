//! Watches a plugin's directory and turns bursts of file events into one [`ReloadRequest`].
//!
//! An editor save is several events: vim writes `4913` to test the directory, writes a `~` backup,
//! renames, then writes `lib.rs`; an atomic save replaces the inode. So the watcher
//!
//! - watches parent *directories*, non-recursively, because a watch on a file dies with its inode;
//! - drops editor temp files ([`is_editor_junk`]) and anything the caller's predicate does not call relevant (the plugin's
//!   developer loop passes its source extensions, the module watch the module's own path);
//! - waits for a quiet period (the debounce) after the first event, and returns one request with every
//!   changed path, with a cap so a file that is rewritten forever cannot postpone the reload forever.
//!
//! Which directories are watched beyond the first is the caller's list of files ([`ConfigWatcher::watch_modules`]), so a
//! file in a sub-directory is observed once it is named, and a file nobody named can only matter if it sits beside one that
//! is. Any relevant file in a watched directory triggers a reload, named or not: a new file can change what a build makes,
//! and a file that failed to build is not in any list until it is fixed.
//!
//! The watches are on the process's one watcher thread ([`crate::dirwatch`]), which reads the events and runs each watcher's
//! debounce: a watcher is a table entry, not a thread. A watcher error, and the kernel's queue overflow, mean events may have been
//! lost. Both surface as a request with no paths, which reloads, because "possibly changed" must not be "unchanged".

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::dirwatch::{Listener, Notice, Scope, Subscription, WatchHandle};

/// A debounced request to reload the plugin.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReloadRequest {
    /// The module files that changed, sorted and without duplicates. Empty when the watcher may have
    /// lost events and cannot say which files changed.
    pub paths: Vec<PathBuf>,
}

/// A failure to set up or re-arm the watcher.
#[derive(Debug, Error)]
pub enum WatchError {
    /// The directory does not exist or cannot be resolved.
    #[error("cannot resolve the watched directory {}: {source}", path.display())]
    Resolve {
        /// The directory as given.
        path: PathBuf,
        /// The file system error.
        source: std::io::Error,
    },
    /// The operating system's watcher refused a directory, for example when `max_user_watches` is spent.
    #[error("cannot watch {}: {source}", path.display())]
    Watch {
        /// The directory that could not be watched.
        path: PathBuf,
        /// The watcher's error.
        source: std::io::Error,
    },
    /// The operating system's watcher could not be created.
    #[error("cannot start the file watcher: {0}")]
    Start(#[source] std::io::Error),
}

/// Whether a changed path can change the plugin: the caller's test, applied after the editor-junk filter.
pub type Relevant = Box<dyn Fn(&Path) -> bool + Send + 'static>;

/// What a debounced watch does with each request. It runs on the watcher thread, so it must not block; it may place the
/// watches again through the [`Directories`] it is given.
type Handler = Box<dyn FnMut(ReloadRequest, &Directories) + Send>;

/// The directories a watch follows: its root and the directories the caller adds, kept in step with what the caller names.
#[derive(Clone)]
pub struct Directories {
    handle: WatchHandle,
    root: PathBuf,
}

impl std::fmt::Debug for Directories {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Directories")
            .field("root", &self.root)
            .field("dirs", &self.watched_dirs())
            .finish()
    }
}

impl Directories {
    /// The watched root directory, canonical.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directories being watched, sorted.
    #[must_use]
    pub fn watched_dirs(&self) -> Vec<PathBuf> {
        self.handle.directories()
    }

    /// Points the watch at the directories of `modules`, the module graph of the current generation,
    /// plus the root directory. Directories that are no longer needed are released.
    ///
    /// Call it after every generation, so a newly imported sub-directory is observed.
    ///
    /// # Errors
    ///
    /// The first directory the operating system's watcher refused (the others are still watched).
    pub fn watch_modules(&self, modules: &[PathBuf]) -> Result<(), WatchError> {
        let mut wanted = BTreeSet::from([self.root.clone()]);
        wanted.extend(
            modules
                .iter()
                .filter_map(|module| module.parent())
                .map(Path::to_path_buf),
        );
        self.watch_dirs(&wanted)
    }

    /// Points the watch at the root and every directory under it, but a directory whose name is in `skip` and what is under it, and
    /// a symbolic link: how a program plugin that is a directory is watched. Directories that are gone are released.
    ///
    /// Call it again after every request, so a directory made since is observed.
    ///
    /// # Errors
    ///
    /// The first directory the operating system's watcher refused (the others are still watched).
    pub fn watch_tree(&self, skip: &[&str]) -> Result<(), WatchError> {
        let mut wanted = BTreeSet::new();
        let mut pending = vec![self.root.clone()];
        while let Some(dir) = pending.pop() {
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
                    if is_dir && !skip.iter().any(|name| entry.file_name() == **name) {
                        pending.push(entry.path());
                    }
                }
            }
            wanted.insert(dir);
        }
        self.watch_dirs(&wanted)
    }

    /// Watches exactly the directories of `wanted`. A directory the kernel stopped watching (it was removed) and is wanted
    /// again is watched again.
    fn watch_dirs(&self, wanted: &BTreeSet<PathBuf>) -> Result<(), WatchError> {
        let watched: BTreeSet<PathBuf> = self.handle.directories().into_iter().collect();
        for dir in watched.difference(wanted) {
            self.handle.unwatch(dir);
        }
        let mut first_error = None;
        for dir in wanted.difference(&watched) {
            if let Err(error) = self.watch_dir(dir) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn watch_dir(&self, dir: &Path) -> Result<(), WatchError> {
        self.handle
            .watch(dir, Scope::Entries)
            .map_err(|source| WatchError::Watch {
                path: dir.to_path_buf(),
                source,
            })
    }
}

/// A debouncing watch over a plugin's directory and the directories of its imported modules, whose requests go to a function that
/// runs on the watcher thread. Dropping it ends the watch, and no request is made once the drop returns.
#[derive(Debug)]
pub struct RequestWatch {
    _subscription: Subscription,
    dirs: Directories,
}

impl RequestWatch {
    /// A watch over `root`, the plugin's directory, that waits `debounce` of quiet after an event before it hands `handler` a
    /// request. A burst that never goes quiet is reported after 20 debounces. `relevant` says which changed paths can change the
    /// plugin (editor junk is dropped before it is asked): see [`with_extensions`].
    ///
    /// Only `root` is watched until [`Directories::watch_modules`] or [`Directories::watch_tree`] adds more.
    ///
    /// # Errors
    ///
    /// `root` cannot be resolved, or the operating system's watcher cannot be started or pointed at it.
    pub fn new(
        root: &Path,
        debounce: Duration,
        relevant: impl Fn(&Path) -> bool + Send + 'static,
        handler: impl FnMut(ReloadRequest, &Directories) + Send + 'static,
    ) -> Result<Self, WatchError> {
        let root = fs::canonicalize(root).map_err(|source| WatchError::Resolve {
            path: root.to_path_buf(),
            source,
        })?;
        let subscription = Subscription::new(|handle| Debouncer {
            relevant: Box::new(relevant),
            debounce,
            max_burst: debounce.saturating_mul(20),
            changed: BTreeSet::new(),
            burst: None,
            dirs: Directories {
                handle,
                root: root.clone(),
            },
            handler: Box::new(handler),
        })
        .map_err(WatchError::Start)?;
        let dirs = Directories {
            handle: subscription.handle().clone(),
            root,
        };
        dirs.watch_dir(&dirs.root)?;
        Ok(Self {
            _subscription: subscription,
            dirs,
        })
    }

    /// The directories the watch follows.
    #[must_use]
    pub fn directories(&self) -> &Directories {
        &self.dirs
    }
}

/// The part of a watch that turns events into requests: it runs on the watcher thread, which asks it when it next needs to run.
struct Debouncer {
    relevant: Relevant,
    debounce: Duration,
    max_burst: Duration,
    /// The paths of the burst so far.
    changed: BTreeSet<PathBuf>,
    /// When the burst began and when its last event came; `None` while nothing is pending.
    burst: Option<(Instant, Instant)>,
    dirs: Directories,
    handler: Handler,
}

impl Listener for Debouncer {
    fn notice(&mut self, notice: Notice, now: Instant) {
        match notice {
            Notice::Changed(path) => {
                if !is_watched(&path, &*self.relevant) {
                    return;
                }
                self.changed.insert(path);
            }
            // A rescan adds no path: an empty request is the "possibly everything" signal.
            Notice::Rescan => {}
        }
        let began = self.burst.map_or(now, |(began, _)| began);
        self.burst = Some((began, now));
    }

    /// A burst ends when `debounce` has passed since its last event, or `max_burst` since its first.
    fn deadline(&self) -> Option<Instant> {
        self.burst
            .map(|(began, last)| (last + self.debounce).min(began + self.max_burst))
    }

    fn tick(&mut self, now: Instant) {
        if self.deadline().is_none_or(|deadline| deadline > now) {
            return;
        }
        self.burst = None;
        let request = ReloadRequest {
            paths: std::mem::take(&mut self.changed).into_iter().collect(),
        };
        (self.handler)(request, &self.dirs);
    }
}

/// A debouncing watcher over a plugin's directory and the directories of its imported modules, whose requests wait in a queue
/// for [`next_request`](Self::next_request).
pub struct ConfigWatcher {
    watch: RequestWatch,
    events: Receiver<ReloadRequest>,
}

impl std::fmt::Debug for ConfigWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigWatcher")
            .field("dirs", self.watch.directories())
            .finish_non_exhaustive()
    }
}

impl ConfigWatcher {
    /// The quiet time that ends a burst of events, when the caller does not choose one.
    pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(100);

    /// A watcher over `root`, the plugin's directory, that waits `debounce` of quiet after an event
    /// before it reports. A burst that never goes quiet is reported after 20 debounces. `relevant` says which
    /// changed paths can change the plugin (editor junk is dropped before it is asked): see [`with_extensions`].
    ///
    /// Only `root` is watched until [`watch_modules`](Self::watch_modules) adds the directories of
    /// imported modules.
    ///
    /// # Errors
    ///
    /// `root` cannot be resolved, or the operating system's watcher cannot be started or pointed at it.
    pub fn new(
        root: &Path,
        debounce: Duration,
        relevant: impl Fn(&Path) -> bool + Send + 'static,
    ) -> Result<Self, WatchError> {
        let (sender, events) = mpsc::channel();
        let watch = RequestWatch::new(root, debounce, relevant, move |request, _| {
            // The receiver is gone when the watcher is being dropped; nothing is left to tell.
            let _ = sender.send(request);
        })?;
        Ok(Self { watch, events })
    }

    /// The watched root directory, canonical.
    pub fn root(&self) -> &Path {
        self.watch.directories().root()
    }

    /// The directories being watched, sorted.
    pub fn watched_dirs(&self) -> Vec<PathBuf> {
        self.watch.directories().watched_dirs()
    }

    /// Points the watcher at the directories of `modules`: see [`Directories::watch_modules`].
    ///
    /// # Errors
    ///
    /// The first directory the operating system's watcher refused (the others are still watched).
    pub fn watch_modules(&mut self, modules: &[PathBuf]) -> Result<(), WatchError> {
        self.watch.directories().watch_modules(modules)
    }

    /// Points the watcher at the root and every directory under it: see [`Directories::watch_tree`].
    ///
    /// # Errors
    ///
    /// The first directory the operating system's watcher refused (the others are still watched).
    pub fn watch_tree(&mut self, skip: &[&str]) -> Result<(), WatchError> {
        self.watch.directories().watch_tree(skip)
    }

    /// Waits up to `wait` for a relevant change and returns the debounced request, or `None` when nothing relevant
    /// happened. The debounce runs out on the watcher thread, so an editor's several writes are one request.
    pub fn next_request(&self, wait: Duration) -> Option<ReloadRequest> {
        self.events.recv_timeout(wait).ok()
    }
}

/// Whether a changed path counts: not an editor's scratch file, and relevant to the caller.
fn is_watched(path: &Path, relevant: &dyn Fn(&Path) -> bool) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    !is_editor_junk(name) && relevant(path)
}

/// A relevance test that accepts the files whose extension is one of `extensions` (written without the dot): a caller that
/// passes its source extensions.
pub fn with_extensions(extensions: &'static [&'static str]) -> impl Fn(&Path) -> bool + Send + 'static {
    move |path| {
        path.extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| extensions.contains(&extension))
    }
}

/// Whether `name` is an editor's temp, backup or lock file name.
///
/// - `lib.rs~`: backup (vim, emacs, gedit).
/// - `.lib.rs.swp`, `.swo`, `.swx`: vim swap files.
/// - `4913` and its successors: vim's "can I write here" probe, only digits.
/// - `.#lib.rs`: emacs lock link. `#lib.rs#`: emacs auto-save.
pub fn is_editor_junk(name: &str) -> bool {
    name.ends_with('~')
        || name.ends_with(".swp")
        || name.ends_with(".swo")
        || name.ends_with(".swx")
        || name.starts_with(".#")
        || (name.starts_with('#') && name.ends_with('#'))
        || (!name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tempfile::TempDir;

    use super::{ConfigWatcher, is_editor_junk, is_watched, with_extensions};

    /// The quiet time that ends a burst. A test writes its burst in microseconds, but a loaded machine can stall the
    /// writing thread for far longer than a short debounce, and the stalled burst would be reported as two requests.
    /// The debounce is longer than any stall a test machine is likely to see.
    const DEBOUNCE: Duration = Duration::from_secs(1);
    /// Long enough for inotify to deliver and the debounce to pass on a loaded CI machine.
    const PATIENCE: Duration = Duration::from_secs(10);
    /// Long enough that an event already on its way has arrived, so a test that expects none sees none. It never
    /// decides whether a burst was one request: the debounce does.
    const QUIET: Duration = Duration::from_millis(600);

    fn config_dir() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = fs::canonicalize(dir.path()).expect("the temp dir exists");
        (dir, path)
    }

    const SOURCES: &[&str] = &["rs", "toml"];

    fn watcher(root: &Path) -> ConfigWatcher {
        ConfigWatcher::new(root, DEBOUNCE, with_extensions(SOURCES)).expect("a watcher")
    }

    #[test]
    fn junk_names_are_recognised() {
        for junk in [
            "lib.rs~",
            ".lib.rs.swp",
            ".lib.rs.swx",
            "4913",
            "5036",
            ".#lib.rs",
            "#lib.rs#",
        ] {
            assert!(is_editor_junk(junk), "{junk}");
        }
        for real in ["lib.rs", "Cargo.toml", "x.rs", "4913.rs", ".hidden.rs"] {
            assert!(!is_editor_junk(real), "{real}");
        }
    }

    #[test]
    fn only_relevant_files_that_are_not_junk_are_watched() {
        let sources = with_extensions(SOURCES);
        for yes in ["/c/lib.rs", "/c/src/x.rs", "/c/Cargo.toml"] {
            assert!(is_watched(Path::new(yes), &sources), "{yes}");
        }
        for no in [
            "/c/notes.txt",
            "/c/lib.rs~",
            "/c/.lib.rs.swp",
            "/c/4913",
            "/c/dir",
            "/c/x.rs.bak",
        ] {
            assert!(!is_watched(Path::new(no), &sources), "{no}");
        }
    }

    #[test]
    fn the_caller_chooses_which_extensions_matter() {
        let (_dir, root) = config_dir();
        let watcher = ConfigWatcher::new(&root, DEBOUNCE, with_extensions(&["so", "toml"])).expect("a watcher");
        fs::write(root.join("init.rs"), "fn main() {}\n").expect("a source the predicate does not name");
        assert_eq!(watcher.next_request(QUIET), None, "rs is not watched here");
        fs::write(root.join("libplugin.so"), "x").expect("libplugin.so");
        fs::write(root.join("plugin.toml"), "x").expect("plugin.toml");
        let request = watcher.next_request(PATIENCE).expect("a request");
        assert_eq!(request.paths, vec![root.join("libplugin.so"), root.join("plugin.toml")]);
    }

    #[test]
    fn a_tree_is_watched_below_its_root_but_not_in_the_directories_it_skips() {
        let (_dir, root) = config_dir();
        fs::create_dir_all(root.join("src/deep")).expect("src/deep");
        fs::create_dir_all(root.join("target/debug")).expect("target/debug");
        let mut watcher = watcher(&root);
        watcher.watch_tree(&["target"]).expect("the tree is watched");
        assert_eq!(
            watcher.watched_dirs(),
            vec![root.clone(), root.join("src"), root.join("src/deep")]
        );
        fs::write(root.join("target/debug/x.rs"), "1;\n").expect("a build's file");
        assert_eq!(watcher.next_request(QUIET), None, "target is not watched");
        fs::write(root.join("src/deep/x.rs"), "1;\n").expect("a source deep down");
        let request = watcher.next_request(PATIENCE).expect("a request");
        assert_eq!(request.paths, vec![root.join("src/deep/x.rs")]);
        fs::create_dir(root.join("lib")).expect("a new directory");
        watcher.watch_tree(&["target"]).expect("the tree is watched again");
        assert!(watcher.watched_dirs().contains(&root.join("lib")));
    }

    #[test]
    fn a_write_to_a_module_is_one_request_with_its_path() {
        let (_dir, root) = config_dir();
        fs::write(root.join("lib.rs"), "1;\n").expect("lib.rs");
        let watcher = watcher(&root);
        fs::write(root.join("lib.rs"), "2;\n").expect("lib.rs is rewritten");
        let request = watcher.next_request(PATIENCE).expect("a request");
        assert_eq!(request.paths, vec![root.join("lib.rs")]);
        assert_eq!(watcher.next_request(QUIET), None, "one burst, one request");
    }

    #[test]
    fn a_vim_style_save_is_one_request_and_names_only_the_module() {
        let (_dir, root) = config_dir();
        fs::write(root.join("lib.rs"), "1;\n").expect("lib.rs");
        let watcher = watcher(&root);
        // The sequence vim produces: probe file, backup, swap file, then the real write.
        fs::write(root.join("4913"), "").expect("probe");
        fs::remove_file(root.join("4913")).expect("probe removed");
        fs::write(root.join(".lib.rs.swp"), "swap").expect("swap");
        fs::rename(root.join("lib.rs"), root.join("lib.rs~")).expect("backup");
        fs::write(root.join("lib.rs"), "2;\n").expect("new lib.rs");
        fs::remove_file(root.join(".lib.rs.swp")).expect("swap removed");
        let request = watcher.next_request(PATIENCE).expect("a request");
        assert_eq!(request.paths, vec![root.join("lib.rs")]);
        assert_eq!(watcher.next_request(QUIET), None);
    }

    #[test]
    fn junk_and_non_module_files_alone_do_not_fire() {
        let (_dir, root) = config_dir();
        let watcher = watcher(&root);
        for junk in ["4913", ".lib.rs.swp", "lib.rs~", ".#lib.rs", "notes.txt"] {
            fs::write(root.join(junk), "x").expect("junk file");
        }
        assert_eq!(watcher.next_request(QUIET), None);
    }

    #[test]
    fn fifty_rapid_writes_are_one_request() {
        let (_dir, root) = config_dir();
        let watcher = watcher(&root);
        for n in 0..50 {
            fs::write(root.join("lib.rs"), format!("{n};\n")).expect("lib.rs");
        }
        let request = watcher.next_request(PATIENCE).expect("a request");
        assert_eq!(request.paths, vec![root.join("lib.rs")]);
        assert_eq!(watcher.next_request(QUIET), None, "no second request");
    }

    #[test]
    fn a_module_in_a_subdirectory_is_watched_once_registered() {
        let (_dir, root) = config_dir();
        fs::create_dir(root.join("src")).expect("src");
        fs::write(root.join("lib.rs"), "mod x;\n").expect("lib.rs");
        fs::write(root.join("src/x.rs"), "\n").expect("x.rs");
        let mut watcher = watcher(&root);

        // Not registered yet: the root is watched, `src` is not.
        fs::write(root.join("src/x.rs"), "const A: u8 = 1;\n").expect("x.rs");
        assert_eq!(watcher.next_request(QUIET), None);

        watcher
            .watch_modules(&[root.join("lib.rs"), root.join("src/x.rs")])
            .expect("modules register");
        assert_eq!(watcher.watched_dirs(), vec![root.clone(), root.join("src")]);
        fs::write(root.join("src/x.rs"), "const A: u8 = 2;\n").expect("x.rs");
        let request = watcher.next_request(PATIENCE).expect("a request");
        assert_eq!(request.paths, vec![root.join("src/x.rs")]);

        // Dropping the module releases the directory.
        watcher
            .watch_modules(&[root.join("lib.rs")])
            .expect("modules re-register");
        assert_eq!(watcher.watched_dirs(), vec![root.clone()]);
        fs::write(root.join("src/x.rs"), "const A: u8 = 3;\n").expect("x.rs");
        assert_eq!(watcher.next_request(QUIET), None);
    }

    #[test]
    fn writes_to_two_modules_in_one_burst_name_both() {
        let (_dir, root) = config_dir();
        let watcher = watcher(&root);
        fs::write(root.join("b.rs"), "1;\n").expect("b.rs");
        fs::write(root.join("a.rs"), "1;\n").expect("a.rs");
        let request = watcher.next_request(PATIENCE).expect("a request");
        assert_eq!(request.paths, vec![root.join("a.rs"), root.join("b.rs")]);
    }

    #[test]
    fn a_missing_config_directory_is_an_error() {
        let (_dir, root) = config_dir();
        let error = ConfigWatcher::new(&root.join("absent"), DEBOUNCE, with_extensions(SOURCES))
            .expect_err("no such directory");
        assert!(error.to_string().contains("absent"), "{error}");
    }
}
