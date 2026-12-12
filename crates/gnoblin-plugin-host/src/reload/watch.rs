//! Watches the files a native plugin is loaded from and turns a change into a reload request.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::watch::{RequestWatch, WatchError};

use super::{ReloadController, ReloadTrigger};

/// Watches the module file of a native plugin (and, for a symlink, the file it points at), so that a rebuild reloads the
/// plugin.
///
/// Only those files matter: a plugin's build directory (`target/debug`) is full of files a build writes that are not the
/// library, and a reload for each would be a reload for nothing. A symlink is watched at both ends, because the build
/// writes the target and the user may have replaced the link. The files need not exist yet: a build that has not finished
/// leaves none, and its arrival is the event.
pub struct ModuleWatch {
    watch: RequestWatch,
}

impl std::fmt::Debug for ModuleWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleWatch")
            .field("dirs", &self.watch.directories().watched_dirs())
            .finish()
    }
}

impl ModuleWatch {
    /// Watches `files` (each a module, or the target of one that is a link) and, `debounce` of quiet after a change, asks
    /// `controller` for a reload naming the files that changed ([`ReloadTrigger::Files`]; none when events may have been lost).
    /// The request is made on the process's file watcher thread. Dropping the watch ends it, and no request is made after the
    /// drop returns.
    ///
    /// # Errors
    ///
    /// A file's directory cannot be resolved or watched.
    pub fn new(files: &[PathBuf], debounce: Duration, controller: ReloadController) -> Result<Self, WatchError> {
        let (dirs, wanted) = Self::targets(files)?;
        let first = dirs.iter().next().cloned().ok_or_else(|| WatchError::Resolve {
            path: PathBuf::new(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "no file to watch"),
        })?;
        let modules: Vec<PathBuf> = wanted.iter().cloned().collect();
        let watch = RequestWatch::new(
            &first,
            debounce,
            move |path| wanted.contains(path),
            move |request, _| {
                controller.request(ReloadTrigger::Files(request.paths));
            },
        )?;
        watch.directories().watch_modules(&modules)?;
        Ok(Self { watch })
    }

    /// The canonical directories to watch and the canonical paths of the files that count: each file as named and, when it is
    /// a link that resolves, the file it points at.
    fn targets(files: &[PathBuf]) -> Result<(BTreeSet<PathBuf>, BTreeSet<PathBuf>), WatchError> {
        let mut dirs = BTreeSet::new();
        let mut wanted = BTreeSet::new();
        for file in files {
            let mut names = vec![file.clone()];
            if let Ok(resolved) = fs::canonicalize(file) {
                names.push(resolved);
            }
            for name in names {
                let Some(parent) = name.parent().map(|parent| {
                    if parent.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        parent
                    }
                }) else {
                    continue;
                };
                let parent = fs::canonicalize(parent).map_err(|source| WatchError::Resolve {
                    path: parent.to_path_buf(),
                    source,
                })?;
                if let Some(leaf) = name.file_name() {
                    wanted.insert(parent.join(leaf));
                }
                dirs.insert(parent);
            }
        }
        Ok((dirs, wanted))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const DEBOUNCE: Duration = Duration::from_millis(300);
    const PATIENCE: Duration = Duration::from_secs(10);
    const QUIET: Duration = Duration::from_millis(900);

    /// The request `controller` has by the time `wait` has passed, if one comes.
    fn request(controller: &ReloadController, wait: Duration) -> Option<ReloadTrigger> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(trigger) = controller.take_request() {
                return Some(trigger);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = fs::canonicalize(dir.path()).expect("the dir exists");
        (dir, root)
    }

    #[test]
    fn a_rebuild_of_the_module_is_a_request_and_its_neighbours_are_not() {
        let (_dir, root) = root();
        let module = root.join("libplugin.so");
        fs::write(&module, b"v1").expect("write");
        let controller = ReloadController::new();
        let _watch = ModuleWatch::new(std::slice::from_ref(&module), DEBOUNCE, controller.clone()).expect("a watch");

        fs::write(root.join("libother.so"), b"noise").expect("write");
        fs::write(root.join("build.log"), b"noise").expect("write");
        assert_eq!(request(&controller, QUIET), None, "only the module counts");

        fs::write(&module, b"v2").expect("write");
        assert_eq!(
            request(&controller, PATIENCE),
            Some(ReloadTrigger::Files(vec![module])),
            "the rebuild is seen"
        );
        assert_eq!(request(&controller, QUIET), None, "one burst, one request");
    }

    #[test]
    fn a_module_that_does_not_exist_yet_is_seen_when_the_build_creates_it() {
        let (_dir, root) = root();
        let module = root.join("libplugin.so");
        let controller = ReloadController::new();
        let _watch = ModuleWatch::new(std::slice::from_ref(&module), DEBOUNCE, controller.clone()).expect("a watch");
        fs::write(&module, b"v1").expect("write");
        assert!(request(&controller, PATIENCE).is_some(), "its arrival is the event");
    }

    #[test]
    fn a_link_is_watched_at_both_ends() {
        let (_dir, root) = root();
        let build = root.join("target");
        fs::create_dir(&build).expect("mkdir");
        let real = build.join("libplugin.so");
        fs::write(&real, b"v1").expect("write");
        let link = root.join("plugin.so");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let controller = ReloadController::new();
        let _watch = ModuleWatch::new(std::slice::from_ref(&link), DEBOUNCE, controller.clone()).expect("a watch");
        fs::write(&real, b"v2").expect("write");
        assert_eq!(
            request(&controller, PATIENCE),
            Some(ReloadTrigger::Files(vec![real])),
            "the build writes the target"
        );
    }

    #[test]
    fn modules_in_one_directory_are_each_reloaded_alone() {
        let (_dir, root) = root();
        let modules: Vec<PathBuf> = ["liba.so", "libb.so", "libc.so"]
            .iter()
            .map(|name| root.join(name))
            .collect();
        let watches: Vec<_> = modules
            .iter()
            .map(|module| {
                fs::write(module, b"v1").expect("write");
                let controller = ReloadController::new();
                let watch =
                    ModuleWatch::new(std::slice::from_ref(module), DEBOUNCE, controller.clone()).expect("a watch");
                (watch, controller)
            })
            .collect();
        fs::write(&modules[1], b"v2").expect("write");
        assert_eq!(
            request(&watches[1].1, PATIENCE),
            Some(ReloadTrigger::Files(vec![modules[1].clone()]))
        );
        assert_eq!(request(&watches[0].1, QUIET), None, "the neighbour is not reloaded");
        assert_eq!(
            request(&watches[2].1, QUIET),
            None,
            "the other neighbour is not reloaded"
        );
    }

    #[test]
    fn a_dropped_watch_asks_for_nothing_more() {
        let (_dir, root) = root();
        let module = root.join("libplugin.so");
        fs::write(&module, b"v1").expect("write");
        let controller = ReloadController::new();
        let watch = ModuleWatch::new(std::slice::from_ref(&module), DEBOUNCE, controller.clone()).expect("a watch");
        drop(watch);
        fs::write(&module, b"v2").expect("write");
        assert_eq!(request(&controller, QUIET), None);
    }

    #[test]
    fn watching_nothing_is_an_error() {
        let error = ModuleWatch::new(&[], DEBOUNCE, ReloadController::new()).expect_err("no file");
        assert!(error.to_string().contains("no file to watch"), "{error}");
    }
}
