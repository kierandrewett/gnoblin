//! Where the private copy of a module is made, and how.
//!
//! A load opens a copy of the module unless the module cannot change under the mapping. A reload must be a different file
//! (opening one inode twice returns the same handle and shares its statics, which is what the dynamic loader does with a hard
//! link too), and a build or an install that overwrites the installed file in place would otherwise rewrite the pages of a
//! mapping that is running, or truncate them, which ends the process with `SIGBUS`. The copy is unlinked as soon as `dlopen` has
//! mapped it; the mapping keeps the inode.
//!
//! A module is mapped from its own path, with no copy, when both of these hold:
//!
//! - this process cannot write the file (a package's file, root's, or one whose mode or file system is read-only), so nothing it
//!   runs rewrites the file in place; a package manager or an installer that replaces a file makes a new inode, which no running
//!   mapping holds;
//! - no mapping of the process holds the inode already, so the load is a new library and not the old one again.
//!
//! The pages of such a module are the installed file's own page cache: shared with whatever else maps the file, dropped under
//! pressure, and made once. A file the user can write (a build's output, a checkout, a prefix the user unpacked) is copied,
//! as before, and so is a second load of a file that is mapped.
//!
//! The copies live on disk, not in memory. `$XDG_RUNTIME_DIR` is a tmpfs, and so is any directory a session puts its cache in
//! under it (the developer viewer does): a file there is memory for as long as it is mapped, whole, whether or not its pages are
//! ever touched, so thirty plugin libraries pinned about 58 MiB of RAM that nothing could reclaim. `smaps` counts every touched
//! page of a tmpfs file twice, as `Private_Dirty` (tmpfs pages are never clean) and in `RssShmem`: thirteen libraries of 33 to
//! 38 MB showed 10 to 19 MB of "private dirty" memory each and 181 MB of shared memory together, and none of it was their
//! relocations, which dirty under 1 MB per library (`.data.rel.ro`, `.got` and `.data` are the only writable parts). A copy on
//! disk is ordinary file cache, which the kernel drops under pressure and which costs only the pages the plugin runs. The order
//! of places is:
//!
//! 1. `$XDG_CACHE_HOME/gnoblin/modules/<pid>-<n>` (`~/.cache` when it is unset), the disk-backed place a user owns. The copy is a
//!    reflink (`FICLONE`) when the module and the cache share a btrfs or XFS volume, so it costs no space and no second set of
//!    blocks; on any other file system, or across volumes, it is a byte copy.
//! 2. `$HOME/.cache`, when `$XDG_CACHE_HOME` names a place that fails the checks below.
//! 3. `$XDG_RUNTIME_DIR/gnoblin/modules/<pid>-<n>` (the temporary directory when that is unset), only when no directory of the
//!    first kind can be made: no home, a read-only or full one, or one whose file system refuses `flock` on a directory.
//!
//! A place that is on a memory-backed file system (tmpfs or ramfs) is skipped while any other place works, and used as the last
//! resort when every place is memory: a session with no disk at all still loads.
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
use std::io::{self, BufRead as _};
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

/// What a load opens.
pub(super) struct Opened {
    /// The file to `dlopen`.
    pub path: PathBuf,
    /// Whether `path` is a private copy, which the loader unlinks once it is mapped. False: it is the module's own file, which
    /// must be left where it is.
    pub private: bool,
}

/// What a load of `source` opens: the file itself when it cannot change under the mapping and nothing maps it yet, else a fresh
/// private copy named `gen-<seq>-<its file name>`.
pub(super) fn open(source: &Path, seq: u64) -> Result<Opened, LoadError> {
    if maps_in_place(source) {
        return Ok(Opened {
            path: source.to_owned(),
            private: false,
        });
    }
    make(source, seq).map(|path| Opened { path, private: true })
}

/// Whether `source` can be mapped from its own path: this process cannot write it, and the process holds no mapping of it.
fn maps_in_place(source: &Path) -> bool {
    // Root writes anything, so a file is no safer for being read-only to it.
    if rustix::process::geteuid().is_root() {
        return false;
    }
    let writable = rustix::fs::accessat(
        rustix::fs::CWD,
        source,
        rustix::fs::Access::WRITE_OK,
        rustix::fs::AtFlags::EACCESS,
    )
    .is_ok();
    if writable {
        return false;
    }
    let Ok(meta) = fs::metadata(source) else {
        return false;
    };
    !is_mapped(meta.ino())
}

/// Whether a mapping of this process is of a file with inode `inode`. Only the inode number is compared: the device that
/// `/proc/self/maps` names is not the one `stat` gives on every file system (btrfs), and a collision between file systems only
/// ever costs a copy.
fn is_mapped(inode: u64) -> bool {
    let Ok(maps) = File::open("/proc/self/maps") else {
        // The maps cannot be read, so nothing says the file is not mapped: it is copied.
        return true;
    };
    io::BufReader::new(maps).lines().map_while(Result::ok).any(|line| {
        line.split_ascii_whitespace()
            .nth(4)
            .and_then(|field| field.parse::<u64>().ok())
            == Some(inode)
    })
}

/// Makes a fresh private copy of `source` named `gen-<seq>-<its file name>`, and returns its path.
fn make(source: &Path, seq: u64) -> Result<PathBuf, LoadError> {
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
    let mut in_memory = Vec::new();
    // A place in memory is the last resort: it is tried only when no place on a disk worked.
    let mut tries = bases().into_iter().map(|base| (base, false)).collect::<Vec<_>>();
    while !tries.is_empty() {
        for (base, allow_memory) in std::mem::take(&mut tries) {
            match create_in(&base, allow_memory) {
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
                Err(error) if error.kind() == io::ErrorKind::Unsupported && !allow_memory => {
                    failures.push(format!("{} is in memory", base.display()));
                    in_memory.push(base);
                }
                Err(error) => failures.push(format!("{}: {error}", base.display())),
            }
        }
        tries = std::mem::take(&mut in_memory)
            .into_iter()
            .map(|base| (base, true))
            .collect();
    }
    Err(LoadError::Copy(failures.join("; ")))
}

/// The places to try, best first: the user's cache, the cache under the home when `$XDG_CACHE_HOME` named another place, then
/// the runtime directory (the temporary directory when there is none).
fn bases() -> Vec<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let home_cache = absolute("HOME").map(|home| home.join(".cache"));
    let cache = absolute("XDG_CACHE_HOME");
    let runtime = absolute("XDG_RUNTIME_DIR").unwrap_or_else(std::env::temp_dir);
    let mut bases = Vec::new();
    for base in cache.into_iter().chain(home_cache).chain([runtime]) {
        if !bases.contains(&base) {
            bases.push(base);
        }
    }
    bases
}

/// Whether `dir` is on a file system that is memory: tmpfs or ramfs.
fn memory_backed(dir: &Path) -> io::Result<bool> {
    const TMPFS_MAGIC: i64 = 0x0102_1994;
    const RAMFS_MAGIC: i64 = 0x8584_58f6;
    // `f_type` is an `i64` on x86-64 and another width elsewhere.
    #[allow(clippy::useless_conversion)]
    let kind = i64::try_from(rustix::fs::statfs(dir)?.f_type).unwrap_or(0);
    Ok(kind == TMPFS_MAGIC || kind == RAMFS_MAGIC)
}

/// Makes a locked, private directory for this process under `base/gnoblin/modules`, after removing the directories of processes
/// that no longer run. A base on a memory-backed file system is refused with [`io::ErrorKind::Unsupported`] unless `allow_memory`.
fn create_in(base: &Path, allow_memory: bool) -> io::Result<Scratch> {
    let modules = base.join("gnoblin").join("modules");
    DirBuilder::new().recursive(true).mode(0o700).create(&modules)?;
    if !allow_memory && memory_backed(&modules)? {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a memory-backed file system",
        ));
    }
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
        let first = create_in(base.path(), true).expect("the first directory");
        let second = create_in(base.path(), true).expect("the second directory");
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
        let alive = create_in(base.path(), true).expect("a directory of a running process");
        let fresh = create_in(base.path(), true).expect("the next start");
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
        let next = create_in(base.path(), true).expect("a directory under the next name");
        assert_ne!(next.dir, first);
    }

    #[test]
    fn a_directory_above_ours_that_other_users_can_write_is_refused() {
        let base = tempfile::tempdir().expect("a base");
        fs::create_dir_all(modules_of(base.path())).expect("modules");
        fs::set_permissions(modules_of(base.path()), fs::Permissions::from_mode(0o777)).expect("open it up");
        let error = create_in(base.path(), true).err().expect("a shared parent is refused");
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

    #[test]
    fn a_module_this_process_cannot_write_is_mapped_from_its_own_path_and_one_it_can_write_is_copied() {
        if rustix::process::geteuid().is_root() {
            println!("skipping: root writes any file, so no file is safe from it");
            return;
        }
        let base = tempfile::tempdir().expect("a base");
        let module = base.path().join("libplugin.so");
        fs::write(&module, b"not a library").expect("a module");

        fs::set_permissions(&module, fs::Permissions::from_mode(0o755)).expect("mode");
        assert!(
            !maps_in_place(&module),
            "a build or a copy can rewrite a file its user can write, in place"
        );

        fs::set_permissions(&module, fs::Permissions::from_mode(0o555)).expect("mode");
        assert!(
            maps_in_place(&module),
            "nothing this process runs can write it, and nothing maps it"
        );

        // A link to it is the same file: the file the link names decides, not the link.
        let link = base.path().join("liblink.so");
        std::os::unix::fs::symlink(&module, &link).expect("a link");
        assert!(maps_in_place(&link));
        assert!(
            !maps_in_place(&base.path().join("missing.so")),
            "a file that is not there is not mapped in place"
        );
    }

    #[test]
    fn a_module_a_mapping_of_the_process_holds_is_copied_so_the_second_generation_is_a_different_file() {
        let program = fs::metadata("/proc/self/exe").expect("the test program");
        assert!(is_mapped(program.ino()), "the program's own file is mapped");
        assert!(!is_mapped(u64::MAX), "no file has that inode");
    }

    #[test]
    fn a_place_in_memory_is_refused_while_a_disk_is_there_and_used_when_it_is_all_there_is() {
        let shm = Path::new("/dev/shm");
        if !shm.is_dir() || !memory_backed(shm).unwrap_or(false) {
            println!("skipping: /dev/shm is not a memory file system here");
            return;
        }
        let base = tempfile::tempdir_in(shm).expect("a base in memory");
        let error = create_in(base.path(), false).err().expect("memory is refused");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported, "{error}");
        create_in(base.path(), true).expect("memory is the last resort");
    }
}
