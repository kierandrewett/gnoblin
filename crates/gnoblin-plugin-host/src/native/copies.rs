//! Where the private copy of a module is made, and how.
//!
//! Every load opens a copy of the module, never the installed file: a reload must be a different file (opening one path twice
//! returns the same handle and shares its statics), and a build that overwrites the installed file in place would otherwise
//! rewrite the pages of a mapping that is running. The copy is unlinked as soon as `dlopen` has mapped it; the mapping keeps the
//! inode.
//!
//! The copies live on disk, not in `$XDG_RUNTIME_DIR`. That directory is a tmpfs: a file there is memory for as long as it is
//! mapped, whole, whether or not its pages are ever touched, so thirty plugin libraries pinned about 58 MiB of RAM that nothing
//! could reclaim. A copy on disk is ordinary file cache, which the kernel drops under pressure and which costs only the pages
//! the plugin runs. The order of places is:
//!
//! 1. `$XDG_CACHE_HOME/gnoblin/modules/<pid>-<n>` (`~/.cache` when it is unset), the disk-backed place a user owns. The copy is a
//!    reflink (`FICLONE`) when the module and the cache share a btrfs or XFS volume, so it costs no space and no second set of
//!    blocks; on any other file system, or across volumes, it is a byte copy.
//! 2. `$XDG_RUNTIME_DIR/gnoblin/modules/<pid>-<n>` (the temporary directory when that is unset), only when no directory of the
//!    first kind can be made: no home, a read-only or full one, or one whose file system refuses `flock` on a directory.
//!
//! A directory belongs to one process: it is created `0700`, and its owner holds an exclusive `flock` on it for as long as it
//! runs, so a process that crashed, was killed or lost its power leaves a directory that the next start finds unlocked and
//! removes. A clean exit removes the directory at `atexit`. The lock, not the process id, says who is alive, so a recycled id
//! or another PID namespace on the same home never makes a live directory look dead.
//!
//! The security properties are the ones the runtime directory used to give, checked on every copy: the directory is a real
//! directory (no symlink), owned by this user and mode `0700`; the two directories above it are owned by this user and not
//! writable by anyone else, so no other user can plant or swap a file we then `dlopen`; the copy is made with
//! `O_CREAT | O_EXCL`, so a planted file or symlink is an error.
#![allow(unsafe_code)]

use core::ffi::c_int;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, PoisonError};

use super::LoadError;
use crate::log;

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> c_int;
}

/// The directory of this process, and the descriptor whose lock says the process is alive.
struct Scratch {
    dir: PathBuf,
    /// Never read: it holds the `flock`, which the kernel releases when the process ends.
    _lock: File,
}

static SCRATCH: Mutex<Option<Scratch>> = Mutex::new(None);
static EXIT_HOOK: Once = Once::new();

/// How many names `<pid>-<n>` to try before giving up: a name is taken only by a live process of another PID namespace with the
/// same id, or by a directory another start is removing.
const NAME_TRIES: u32 = 16;

/// Makes a fresh private copy of `source` named `gen-<seq>-<its file name>`, and returns its path.
pub(super) fn make(source: &Path, seq: u64) -> Result<PathBuf, LoadError> {
    let dir = directory()?;
    let name = source
        .file_name()
        .map_or_else(|| "module".to_owned(), |name| name.to_string_lossy().into_owned());
    let file = format!("gen-{seq}-{name}");
    let target = dir.join(&file);
    copy_into(&dir, source, &file)
        .map_err(|error| LoadError::Copy(format!("{} -> {}: {error}", source.display(), target.display())))
}

/// This process's directory, made on first use and checked on every call (it is private, it is ours). One that was removed
/// under the process (a cleaner of the cache) is made again.
fn directory() -> Result<PathBuf, LoadError> {
    let mut slot = SCRATCH.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(scratch) = slot.as_ref() {
        match check_private(&scratch.dir) {
            Ok(()) => return Ok(scratch.dir.clone()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(LoadError::Copy(error.to_string())),
        }
    }
    let mut failures = Vec::new();
    for base in bases() {
        match create_in(&base) {
            Ok(scratch) => {
                if !failures.is_empty() {
                    log::warn!(
                        "plugin module copies are in {} because {}",
                        scratch.dir.display(),
                        failures.join("; ")
                    );
                }
                let dir = scratch.dir.clone();
                *slot = Some(scratch);
                // SAFETY: the callback is an `extern "C" fn()` that never unwinds and lives in this library, which is never unmapped.
                EXIT_HOOK.call_once(|| unsafe {
                    atexit(remove_at_exit);
                });
                return Ok(dir);
            }
            Err(error) => failures.push(format!("{}: {error}", base.display())),
        }
    }
    Err(LoadError::Copy(failures.join("; ")))
}

/// The places to try, best first: the user's cache, then the runtime directory (the temporary directory when there is none).
fn bases() -> Vec<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let cache = absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|home| home.join(".cache")));
    let runtime = absolute("XDG_RUNTIME_DIR").unwrap_or_else(std::env::temp_dir);
    cache.into_iter().chain([runtime]).collect()
}

/// Makes a locked, private directory for this process under `base/gnoblin/modules`, after removing the directories of processes
/// that no longer run.
fn create_in(base: &Path) -> io::Result<Scratch> {
    let modules = base.join("gnoblin").join("modules");
    DirBuilder::new().recursive(true).mode(0o700).create(&modules)?;
    // The directories above ours are not ours alone to trust: nobody else may write there, or they could swap our directory.
    if let Some(parent) = modules.parent() {
        check_not_shared(parent)?;
    }
    check_not_shared(&modules)?;
    sweep(&modules);
    for attempt in 0..NAME_TRIES {
        let dir = modules.join(format!("{}-{attempt}", std::process::id()));
        if let Some(scratch) = claim(dir, || {})? {
            return Ok(scratch);
        }
    }
    Err(io::Error::other(format!(
        "no free directory name under {}",
        modules.display()
    )))
}

/// Makes `dir`, opens it and locks it. `None` when the name is lost to another start: it exists, or a sweep that found it unlocked
/// locked it, or removed it, before this process locked it; the caller takes the next name. `after_mkdir` runs between the
/// `mkdir` and the open, where a sweep can strike: a test puts it there.
fn claim(dir: PathBuf, after_mkdir: impl FnOnce()) -> io::Result<Option<Scratch>> {
    match DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
        Err(error) => return Err(error),
    }
    after_mkdir();
    let lock = match File::open(&dir) {
        Ok(lock) => lock,
        // Another start's sweep removed the directory before we opened it.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match lock.try_lock() {
        Ok(()) => {}
        // Another start's sweep took it between our `mkdir` and our lock: it is being removed.
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    // A sweep that locked the directory first may also have removed it already.
    let named = fs::symlink_metadata(&dir);
    let held = lock.metadata()?;
    if !named.is_ok_and(|named| named.dev() == held.dev() && named.ino() == held.ino()) {
        return Ok(None);
    }
    check_private(&dir)?;
    Ok(Some(Scratch { dir, _lock: lock }))
}

/// Removes the directories under `modules` that this user made and no process holds: their process is gone.
fn sweep(modules: &Path) {
    let Ok(entries) = fs::read_dir(modules) else {
        return;
    };
    let me = rustix::process::geteuid().as_raw();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || meta.uid() != me {
            continue;
        }
        let Ok(dir) = File::open(&path) else {
            continue;
        };
        // The lock is held by the process the directory belongs to; this one is free only when that process has ended.
        if dir.try_lock().is_ok() {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// The directory a copy goes in: a real directory, owned by this user, closed to everyone else.
fn check_private(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not private to this user (owner {}, mode {:o}); refusing to load code from it",
                dir.display(),
                meta.uid(),
                meta.mode() & 0o777
            ),
        ));
    }
    Ok(())
}

/// A directory that holds ours: owned by this user, and not writable by group or others.
fn check_not_shared(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not owned by this user or is writable by others (owner {}, mode {:o}); refusing to load code from below it",
                dir.display(),
                meta.uid(),
                meta.mode() & 0o777
            ),
        ));
    }
    Ok(())
}

/// Makes `dir/name` as a copy of `source`: `O_CREAT | O_EXCL`, so a planted file or symlink is an error. A reflink when the file
/// system can make one, bytes otherwise.
fn copy_into(dir: &Path, source: &Path, name: &str) -> io::Result<PathBuf> {
    let target = dir.join(name);
    let source = File::open(source)?;
    let destination = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&target)?;
    // The clone is all or nothing, so a refusal (another volume, a file system without it, gVisor) leaves the file empty for the
    // byte copy.
    if rustix::fs::ioctl_ficlone(&destination, &source).is_err() {
        io::copy(&mut &source, &mut &destination)?;
    }
    Ok(target)
}

/// At a clean end of the process: removes its directory (the copies are unlinked already, so it is empty). It skips the work when
/// a thread holds the slot, and a crash is cleaned up by the next start's sweep.
extern "C" fn remove_at_exit() {
    if let Ok(slot) = SCRATCH.try_lock()
        && let Some(scratch) = slot.as_ref()
    {
        let _ = fs::remove_dir_all(&scratch.dir);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn modules_of(base: &Path) -> PathBuf {
        base.join("gnoblin").join("modules")
    }

    #[test]
    fn a_directory_is_private_and_a_second_one_of_the_same_process_gets_its_own_name() {
        let base = tempfile::tempdir().expect("a base");
        let first = create_in(base.path()).expect("the first directory");
        let second = create_in(base.path()).expect("the second directory");
        assert_ne!(first.dir, second.dir);
        for scratch in [&first, &second] {
            let meta = fs::metadata(&scratch.dir).expect("it exists");
            assert_eq!(meta.mode() & 0o777, 0o700, "{}", scratch.dir.display());
            assert!(
                scratch.dir.starts_with(modules_of(base.path())),
                "{}",
                scratch.dir.display()
            );
        }
    }

    #[test]
    fn the_next_start_removes_the_directory_of_a_process_that_ended_and_keeps_one_that_runs() {
        let base = tempfile::tempdir().expect("a base");
        let modules = modules_of(base.path());
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&modules)
            .expect("modules");
        // A crash leaves a directory with nothing holding it, and maybe a copy that was not unlinked yet.
        let dead = modules.join("4000000-0");
        fs::create_dir(&dead).expect("a dead directory");
        fs::write(dead.join("gen-1-libx.so"), b"left behind").expect("a leftover copy");
        let alive = create_in(base.path()).expect("a directory of a running process");
        let fresh = create_in(base.path()).expect("the next start");
        assert!(!dead.exists(), "the directory nobody holds is removed");
        assert!(alive.dir.exists(), "the directory a process holds stays");
        assert!(fresh.dir.exists());
    }

    #[test]
    fn a_name_a_sweep_removes_or_locks_before_we_lock_it_is_lost_and_the_next_name_is_taken() {
        let base = tempfile::tempdir().expect("a base");
        let modules = modules_of(base.path());
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&modules)
            .expect("modules");

        // The sweep removes the fresh directory between our `mkdir` and our open: a lost name, not an error.
        let removed = modules.join("1-0");
        let lost = claim(removed.clone(), || {
            fs::remove_dir(&removed).expect("the sweep removes it")
        })
        .expect("no error");
        assert!(lost.is_none());

        // The sweep locks it in that window: also a lost name, and the sweep's directory is left to it.
        let locked = modules.join("1-1");
        let mut sweeping: Vec<File> = Vec::new();
        let lost = claim(locked.clone(), || {
            let dir = File::open(&locked).expect("the sweep opens it");
            dir.try_lock().expect("the sweep locks it");
            sweeping.push(dir);
        })
        .expect("no error");
        assert!(lost.is_none());
        assert_eq!(sweeping.len(), 1);
        assert!(locked.exists());

        // No sweep: the name is ours. A taken name is lost, not an error either.
        let free = modules.join("1-2");
        let ours = claim(free.clone(), || {}).expect("no error").expect("the name is ours");
        assert_eq!(ours.dir, free);
        assert!(claim(free, || {}).expect("no error").is_none());

        // `create_in` itself goes on to a free name when its first is lost.
        let first = modules.join(format!("{}-0", std::process::id()));
        fs::create_dir(&first).expect("a name held by someone");
        let _held = File::open(&first).expect("open");
        _held.try_lock().expect("held");
        let next = create_in(base.path()).expect("a directory under the next name");
        assert_ne!(next.dir, first);
    }

    #[test]
    fn a_directory_above_ours_that_other_users_can_write_is_refused() {
        let base = tempfile::tempdir().expect("a base");
        fs::create_dir_all(modules_of(base.path())).expect("modules");
        fs::set_permissions(modules_of(base.path()), fs::Permissions::from_mode(0o777)).expect("open it up");
        let error = create_in(base.path()).err().expect("a shared parent is refused");
        assert!(error.to_string().contains("writable by others"), "{error}");
    }

    #[test]
    fn a_directory_that_is_not_closed_to_others_is_refused() {
        let base = tempfile::tempdir().expect("a base");
        let dir = base.path().join("open");
        fs::create_dir(&dir).expect("dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("mode");
        let error = check_private(&dir).expect_err("0755 is not private");
        assert!(error.to_string().contains("not private to this user"), "{error}");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("mode");
        check_private(&dir).expect("0700 is private");
    }

    #[test]
    fn a_copy_has_the_bytes_and_mode_of_the_module_and_never_replaces_a_planted_file() {
        let base = tempfile::tempdir().expect("a base");
        let source = base.path().join("libplugin.so");
        let bytes: Vec<u8> = (0..70_000u32).map(|n| (n % 251) as u8).collect();
        fs::write(&source, &bytes).expect("a module");
        let dir = base.path().join("copies");
        DirBuilder::new().mode(0o700).create(&dir).expect("dir");

        let copy = copy_into(&dir, &source, "gen-1-libplugin.so").expect("a copy");
        assert_eq!(fs::read(&copy).expect("readable"), bytes);
        assert_eq!(fs::metadata(&copy).expect("meta").mode() & 0o777, 0o700);

        // The name is taken: a second copy is an error and leaves the first alone.
        let error = copy_into(&dir, &source, "gen-1-libplugin.so").expect_err("exists");
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&copy).expect("readable"), bytes);

        // A symlink planted at the name is not followed.
        let victim = base.path().join("victim");
        fs::write(&victim, b"keep").expect("victim");
        std::os::unix::fs::symlink(&victim, dir.join("gen-2-libplugin.so")).expect("symlink");
        copy_into(&dir, &source, "gen-2-libplugin.so").expect_err("a planted symlink is refused");
        assert_eq!(fs::read(&victim).expect("victim"), b"keep");
    }
}
