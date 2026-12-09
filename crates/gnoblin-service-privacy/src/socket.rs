//! Knowing when PipeWire can be connected to, without asking it.
//!
//! The PipeWire thread used to retry every two seconds for as long as no daemon ran, which is a wake and a connection attempt
//! twice a second for a session that never has one. A daemon listens on a socket in the runtime directory, so the thread
//! instead sleeps until that socket exists: [`wait_for`] watches the directory with inotify and returns the moment the entry is
//! created. A daemon that starts later is connected to within [`SETTLE`] of its socket appearing; one that never starts costs
//! nothing.

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

/// The socket name PipeWire listens on when `PIPEWIRE_REMOTE` names none.
const DEFAULT_REMOTE: &str = "pipewire-0";

/// How long to let a daemon that just created its socket start listening on it before the connection is tried.
pub const SETTLE: Duration = Duration::from_millis(100);

/// The longest [`wait_for`] sleeps without an event, so a runtime directory that was replaced under the watch is noticed.
pub const RECHECK: Duration = Duration::from_secs(600);

/// Where the PipeWire client connects: `PIPEWIRE_REMOTE` as a path when it is absolute, otherwise that name (default
/// `pipewire-0`) in `PIPEWIRE_RUNTIME_DIR`, else `XDG_RUNTIME_DIR`. `None` when there is no directory to name.
///
/// `env` looks a variable up, so a test supplies its own instead of changing the process's.
pub fn path(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let remote = env("PIPEWIRE_REMOTE").filter(|remote| !remote.is_empty());
    // A remote may carry connection properties after a `?`; the socket name is before them.
    let remote = remote.map(|remote| match remote.to_string_lossy().split_once('?') {
        Some((name, _)) => OsString::from(name),
        None => remote,
    });
    if let Some(remote) = &remote
        && Path::new(remote).is_absolute()
    {
        return Some(PathBuf::from(remote));
    }
    let dir = ["PIPEWIRE_RUNTIME_DIR", "XDG_RUNTIME_DIR"]
        .into_iter()
        .find_map(|name| env(name).filter(|dir| !dir.is_empty()))?;
    let name = remote.unwrap_or_else(|| OsString::from(DEFAULT_REMOTE));
    Some(Path::new(&dir).join(name))
}

/// What [`wait_for`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    /// The entry exists: a daemon may be listening on it.
    Present,
    /// `limit` passed with no entry.
    TimedOut,
    /// The directory cannot be watched (it does not exist, or inotify is unavailable), so nothing says when a socket appears and
    /// the caller must poll.
    Unwatchable,
}

/// Blocks until `socket` exists, which is at once when it already does, and for at most `limit`.
///
/// The directory is watched for entries created or moved into it, and the entry is looked for again after the watch is in
/// place, so a socket created in between is not missed. The thread is in `poll` the whole time: no timer, no wakeups.
pub fn wait_for(socket: &Path, limit: Duration) -> Waited {
    let Some(dir) = socket.parent() else {
        return Waited::Unwatchable;
    };
    let Ok(watch) = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK) else {
        return Waited::Unwatchable;
    };
    if inotify::add_watch(&watch, dir, WatchFlags::CREATE | WatchFlags::MOVED_TO).is_err() {
        return Waited::Unwatchable;
    }
    let deadline = std::time::Instant::now() + limit;
    loop {
        if socket.exists() {
            return Waited::Present;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Waited::TimedOut;
        }
        if !readable(&watch, left) {
            return Waited::TimedOut;
        }
        drain(&watch);
    }
}

/// Waits up to `left` for `watch` to have an event; false when it did not.
fn readable(watch: &OwnedFd, left: Duration) -> bool {
    let timeout = Timespec {
        tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(left.subsec_nanos()),
    };
    let mut fds = [PollFd::new(watch, PollFlags::IN)];
    // An interrupted poll is not a timeout: the loop looks for the entry and waits again.
    match poll(&mut fds, Some(&timeout)) {
        Ok(ready) => ready > 0,
        Err(_) => true,
    }
}

/// Reads and drops what the watch has queued, so the next wait blocks until something new happens.
fn drain(watch: &OwnedFd) {
    let mut buffer = [0_u8; 4096];
    while rustix::io::read(watch, &mut buffer).is_ok_and(|read| read > 0) {}
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(*value))
        }
    }

    #[test]
    fn the_socket_is_pipewire_zero_in_the_runtime_dir_by_default() {
        assert_eq!(
            path(env(&[("XDG_RUNTIME_DIR", "/run/user/1000")])),
            Some(PathBuf::from("/run/user/1000/pipewire-0"))
        );
    }

    #[test]
    fn pipewire_runtime_dir_and_remote_win_over_the_defaults() {
        let pairs = [
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("PIPEWIRE_RUNTIME_DIR", "/run/pw"),
            ("PIPEWIRE_REMOTE", "pipewire-1?media.category=Capture"),
        ];
        assert_eq!(path(env(&pairs)), Some(PathBuf::from("/run/pw/pipewire-1")));
    }

    #[test]
    fn an_absolute_remote_is_the_socket_and_no_directory_is_no_socket() {
        assert_eq!(
            path(env(&[("PIPEWIRE_REMOTE", "/tmp/pw.sock")])),
            Some(PathBuf::from("/tmp/pw.sock"))
        );
        assert_eq!(path(env(&[])), None);
    }

    #[test]
    fn a_socket_that_exists_is_found_at_once() {
        let dir = tempfile::tempdir().expect("a directory");
        let socket = dir.path().join("pipewire-0");
        std::fs::write(&socket, b"").expect("the entry");
        let started = Instant::now();
        assert_eq!(wait_for(&socket, Duration::from_secs(30)), Waited::Present);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_socket_that_appears_later_ends_the_wait_when_it_does_and_not_before() {
        let dir = tempfile::tempdir().expect("a directory");
        let socket = dir.path().join("pipewire-0");
        let creator = {
            let socket = socket.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                // Another entry first: it must not end the wait.
                std::fs::write(socket.with_file_name("pipewire-0.lock"), b"").expect("the lock");
                std::thread::sleep(Duration::from_millis(300));
                std::fs::write(&socket, b"").expect("the socket");
            })
        };
        let started = Instant::now();
        assert_eq!(wait_for(&socket, Duration::from_secs(30)), Waited::Present);
        let took = started.elapsed();
        creator.join().expect("the creator ends");
        assert!(
            took >= Duration::from_millis(700),
            "returned before the socket: {took:?}"
        );
        assert!(took < Duration::from_secs(5), "did not notice the socket: {took:?}");
    }

    #[test]
    fn no_socket_times_out_and_a_missing_directory_cannot_be_watched() {
        let dir = tempfile::tempdir().expect("a directory");
        let socket = dir.path().join("pipewire-0");
        assert_eq!(wait_for(&socket, Duration::from_millis(300)), Waited::TimedOut);
        let missing = dir.path().join("absent").join("pipewire-0");
        assert_eq!(wait_for(&missing, Duration::from_millis(300)), Waited::Unwatchable);
    }
}
