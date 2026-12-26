//! `gnoblinctl plugin watch [DIR]`: rebuild a native plugin when its source changes, so a session that runs it loads the new
//! library.
//!
//! The plugin runs from its config.kdl line: symlink `target/debug/lib<name>.so` into `~/.config/gnoblin/plugins` and write
//! `<name> true` (or `<name> { path "…/lib<name>.so" }` for a file kept elsewhere). The contract with the running session is the
//! library file itself: the plugin host watches the module it loaded (`ModuleWatch`, following the symlink to the file the build
//! writes) and reloads when the file changes, so this command needs no session and no socket. A build that succeeds rewrites the
//! library and the session reloads it; a build that fails leaves the library as it was, so the running plugin stays, and the
//! compiler's output is printed here. The session never runs cargo.
//!
//! ```text
//! gnoblinctl plugin watch [DIR] [--once] [--release] [--debounce MS] [-- CARGO_ARGS...]
//! ```
//!
//! `DIR` is a directory with a `Cargo.toml` (or the manifest itself), the working directory when it is left out. `--once` builds
//! once and exits with the build's status.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gnoblin_plugin_host::reload::BuildStep;
use gnoblin_plugin_host::watch::ConfigWatcher;

/// What `plugin watch` was asked to do.
#[derive(Debug)]
pub(crate) struct WatchRequest {
    /// The project directory or its `Cargo.toml`, as given.
    pub(crate) project: PathBuf,
    /// Build once and exit with the build's status.
    pub(crate) once: bool,
    /// The quiet time that ends a burst of saves.
    pub(crate) debounce: Duration,
    /// Arguments added to `cargo build`.
    pub(crate) cargo_args: Vec<String>,
}

impl WatchRequest {
    /// The quiet time that ends a burst of saves, when `--debounce` is not given.
    pub(crate) const DEFAULT_DEBOUNCE: Duration = ConfigWatcher::DEFAULT_DEBOUNCE;
}

/// Runs `plugin watch`: builds once and exits with its status (`--once`), or builds and rebuilds until interrupted.
pub(crate) fn run(request: &WatchRequest, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let project = match project_dir(&request.project) {
        Ok(project) => project,
        Err(message) => {
            let _ = writeln!(err, "gnoblinctl: plugin watch: {message}");
            return 1;
        }
    };
    let step = BuildStep::cargo(&project).with_args(&request.cargo_args);
    if request.once {
        return if build(&step, out, err) { 0 } else { 1 };
    }
    let _ = writeln!(out, "watching {} (Ctrl-C to stop)", project.display());
    let never = AtomicBool::new(false);
    match watch(&step, request.debounce, &never, out, err) {
        Ok(()) => 0,
        Err(message) => {
            let _ = writeln!(err, "gnoblinctl: plugin watch: {message}");
            1
        }
    }
}

/// The project directory `given` names, absolute: `given` itself, or the directory of a `Cargo.toml`.
fn project_dir(given: &Path) -> Result<PathBuf, String> {
    let dir = if given.file_name().is_some_and(|name| name == "Cargo.toml") {
        given
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    } else {
        given
    };
    std::fs::canonicalize(dir).map_err(|error| format!("cannot open {}: {error}", dir.display()))
}

/// Whether a changed path can change the build: Rust source and the manifests.
fn source_relevant(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
        || path
            .file_name()
            .is_some_and(|name| name == "Cargo.toml" || name == "Cargo.lock")
}

/// The project directory and every directory under it that holds source: not `target`, not `.git`, not a hidden directory.
fn source_dirs(project: &Path) -> Vec<PathBuf> {
    let mut found = vec![project.to_path_buf()];
    let mut next = 0;
    while let Some(dir) = found.get(next).cloned() {
        next += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "target" || name.starts_with('.') {
                continue;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                found.push(entry.path());
            }
        }
    }
    found
}

/// Builds once and says how it went: a success names the library the session will load, a failure prints the compiler's
/// output.
fn build(step: &BuildStep, out: &mut dyn Write, err: &mut dyn Write) -> bool {
    match step.run() {
        Ok(built) => {
            let _ = writeln!(
                out,
                "built {} in {:.1}s; a session that runs it loads it",
                built.artifact.display(),
                built.took.as_secs_f64()
            );
            true
        }
        Err(failure) => {
            let _ = writeln!(err, "gnoblinctl: plugin watch: {failure}");
            let _ = write!(err, "{}", failure.stderr);
            let _ = writeln!(
                err,
                "gnoblinctl: plugin watch: the library is unchanged, so the running plugin stays"
            );
            false
        }
    }
}

/// Builds, then rebuilds whenever a source file changes, until `stop` is set.
fn watch(
    step: &BuildStep,
    debounce: Duration,
    stop: &AtomicBool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let project = step.project().to_path_buf();
    let mut watcher = ConfigWatcher::new(&project, debounce, source_relevant).map_err(|error| error.to_string())?;
    let rearm = |watcher: &mut ConfigWatcher, err: &mut dyn Write| {
        let dirs: Vec<PathBuf> = source_dirs(&project).iter().map(|dir| dir.join("x")).collect();
        if let Err(error) = watcher.watch_modules(&dirs) {
            let _ = writeln!(err, "gnoblinctl: plugin watch: {error}");
        }
    };
    rearm(&mut watcher, err);
    build(step, out, err);
    while !stop.load(Ordering::Acquire) {
        let Some(request) = watcher.next_request(Duration::from_millis(100)) else {
            continue;
        };
        if request.paths.is_empty() {
            let _ = writeln!(out, "the watcher may have lost events; rebuilding");
        }
        for path in &request.paths {
            let _ = writeln!(out, "changed {}", path.display());
        }
        build(step, out, err);
        rearm(&mut watcher, err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use super::*;

    /// A stream the watcher thread writes and the test reads.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Shared {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("not poisoned")).into_owned()
        }
    }

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("not poisoned").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_manifest_names_its_directory_and_a_bare_one_the_working_directory() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let project = fs::canonicalize(dir.path()).expect("exists");
        assert_eq!(project_dir(&project.join("Cargo.toml")), Ok(project.clone()));
        assert_eq!(project_dir(&project), Ok(project.clone()));
        let working = std::env::current_dir().expect("a working directory");
        assert_eq!(
            project_dir(Path::new("Cargo.toml")),
            Ok(fs::canonicalize(working).expect("exists"))
        );
        assert!(project_dir(&project.join("absent")).is_err());
    }

    #[test]
    fn only_source_and_manifests_count_and_target_is_not_walked() {
        for yes in ["/p/code/lib.rs", "/p/build.rs", "/p/Cargo.toml", "/p/Cargo.lock"] {
            assert!(source_relevant(Path::new(yes)), "{yes}");
        }
        for no in ["/p/notes.md", "/p/target/debug/libx.so", "/p/code/data.json"] {
            assert!(!source_relevant(Path::new(no)), "{no}");
        }
        let dir = tempfile::tempdir().expect("a temp dir");
        for sub in ["code/deep", "target/debug", ".git/objects"] {
            fs::create_dir_all(dir.path().join(sub)).expect("mkdir");
        }
        let found: Vec<String> = source_dirs(dir.path())
            .iter()
            .map(|path| {
                path.strip_prefix(dir.path())
                    .expect("under the project")
                    .display()
                    .to_string()
            })
            .collect();
        assert!(
            found.contains(&"code/deep".to_owned())
                && !found
                    .iter()
                    .any(|dir| dir.starts_with("target") || dir.starts_with(".git")),
            "{found:?}"
        );
    }

    #[test]
    fn an_edit_rebuilds_a_broken_edit_leaves_the_library_and_reports_and_a_fix_rebuilds() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let project = fs::canonicalize(dir.path()).expect("exists");
        fs::create_dir(project.join("code")).expect("mkdir");
        fs::write(project.join("code/plugin.rs"), "one").expect("write");
        let artifact = project.join("libplugin.so");
        let script = "if grep -q BROKEN code/plugin.rs; then echo 'error: broken source' >&2; exit 101; fi; cp code/plugin.rs libplugin.so";
        let step = BuildStep::command(&project, "sh", ["-c", script]).with_artifact(&artifact);
        let (out, err) = (Shared::default(), Shared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (step, mut out, mut err, stop) = (step.clone(), out.clone(), err.clone(), Arc::clone(&stop));
            std::thread::spawn(move || watch(&step, Duration::from_millis(200), &stop, &mut out, &mut err))
        };
        let wait_for = |what: &str, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let content = || fs::read_to_string(&artifact).unwrap_or_default();
        wait_for("the first build", &|| content() == "one");

        fs::write(project.join("code/plugin.rs"), "two").expect("write");
        wait_for("the rebuild", &|| content() == "two");

        fs::write(project.join("code/plugin.rs"), "BROKEN").expect("write");
        wait_for("the failure to be reported", &|| {
            err.text().contains("the running plugin stays")
        });
        assert_eq!(
            content(),
            "two",
            "a failed build leaves the library, so the running plugin stays"
        );
        assert!(
            err.text().contains("broken source"),
            "the compiler's output is printed: {}",
            err.text()
        );

        fs::write(project.join("code/plugin.rs"), "three").expect("write");
        wait_for("the fixed build", &|| content() == "three");
        assert!(out.text().contains("changed "), "{}", out.text());

        stop.store(true, Ordering::Release);
        worker.join().expect("the watcher thread ends").expect("the watch ran");
    }
}
