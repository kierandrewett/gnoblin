//! A session stopped by a termination signal ends as one that stops on its own.
//!
//! `SIGTERM` is how the guardian, a service manager and a test stop the compositor, and a terminal sends `SIGINT` or
//! `SIGHUP`. Each ends the session through its normal stop, within the time the guardian gives it before a kill: the plugins
//! stop and take the programs they started with them, and the session's files are removed: the Wayland, IPC and EIS sockets
//! in the runtime directory, and the X display's lock and socket in `/tmp`. A lock left behind names a dead process, and the
//! next session has to take it over.
//!
//! Each session runs the bundled plugins from a private prefix and Xwayland from `PATH`, with an autostart entry that sleeps:
//! the entry starts once the X server is ready, so a program a plugin started is running and the display is in use when the
//! signal comes. A machine with no Xwayland skips these tests.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal};

use crate::support::native_plugin::{Gnoblin, Home, Launch, PATIENCE, POLL, Prefix};

/// How long a process the session started may take to end once the session has: it was told before the session exited, and
/// Xwayland ends when its connection to the compositor closes.
const ENDED_WITHIN: Duration = Duration::from_secs(5);

/// How long the compositor's stop may take: the guardian's shipped stop grace (`gnoblin_session::Rules`), after which it
/// kills the compositor.
const STOP_TIME: Duration = Duration::from_secs(2);

/// A running session and the prefix its binary and plugins are installed in.
struct Session {
    session: Gnoblin,
    _prefix: Prefix,
}

/// Starts a session of the bundled plugins, as `launch` says, with an X server and an autostart entry `sleeper` that runs
/// `sleep`. `None` when no Xwayland is on `PATH`.
fn start(launch: Launch) -> Option<Session> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    if !std::env::split_paths(&path).any(|dir| dir.join("Xwayland").is_file()) {
        eprintln!("skipping: no `Xwayland` is on PATH, so the session has no X display (install xwayland)");
        return None;
    }
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write(
        "config/gnoblin/config.kdl",
        "autostart {\n    sleeper {\n        command \"/bin/sleep\" \"1000\"\n    }\n}\n",
    );
    let mut session = Gnoblin::launch(home, launch.with_binary(prefix.binary()).with_env("PATH", &path));
    session.wait_serving();
    Some(Session {
        session,
        _prefix: prefix,
    })
}

/// The pid on the line `MARK NAME (... pid P)` the session logged, waiting for it.
#[track_caller]
fn logged_pid(session: &mut Gnoblin, mark: &str) -> i32 {
    let line = session.wait_log(mark, |line| line.contains(mark));
    line.text
        .split("pid ")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .and_then(|pid| pid.trim().parse().ok())
        .unwrap_or_else(|| panic!("no pid in {:?}", line.text))
}

/// An X display a session serves: its number, and the compositor its lock names as the owner.
#[derive(Clone, Copy)]
struct XDisplay {
    number: u32,
    owner: i32,
}

impl XDisplay {
    /// The display whose lock names `owner`, waiting for it.
    #[track_caller]
    fn of(session: &mut Gnoblin, owner: i32) -> Self {
        let locked = || -> Option<u32> {
            std::fs::read_dir("/tmp")
                .ok()?
                .filter_map(Result::ok)
                .find_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    let number = name.strip_prefix(".X")?.strip_suffix("-lock")?.parse().ok()?;
                    (lock_owner(number) == Some(owner)).then_some(number)
                })
        };
        session.wait_for("the compositor holds an X display's lock", |_| locked().is_some());
        let number = locked().expect("the lock was there");
        Self { number, owner }
    }

    fn lock(self) -> PathBuf {
        PathBuf::from(format!("/tmp/.X{}-lock", self.number))
    }

    fn socket(self) -> PathBuf {
        PathBuf::from(format!("/tmp/.X11-unix/X{}", self.number))
    }

    /// Checks that the session let the display go. The tests run side by side, so another session may take the number over
    /// as soon as it is free: the display is left behind when its lock still names its owner, or when it has a socket and no
    /// lock.
    #[track_caller]
    fn assert_released(self, session: &Gnoblin) {
        assert_ne!(
            lock_owner(self.number),
            Some(self.owner),
            "{} outlived the session:\n{}",
            self.lock().display(),
            session.log_text()
        );
        assert!(
            !self.socket().exists() || self.lock().exists(),
            "{} outlived the session:\n{}",
            self.socket().display(),
            session.log_text()
        );
    }
}

/// The pid in the lock of X display `number`, while it has a lock.
fn lock_owner(number: u32) -> Option<i32> {
    std::fs::read_to_string(format!("/tmp/.X{number}-lock"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The sockets a running session serves in its runtime directory: Wayland, IPC and EIS.
fn runtime_sockets(session: &Gnoblin) -> Vec<PathBuf> {
    vec![session.wayland(), session.ipc(), session.home().root().join("eis.sock")]
}

/// The processes named `name` whose parent is `parent`.
fn children_named(parent: i32, name: &str) -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                let Some((head, rest)) = stat.rsplit_once(") ") else {
                    return false;
                };
                let comm = head.split_once(" (").map_or("", |(_, comm)| comm);
                let ppid = rest.split_whitespace().nth(1).and_then(|ppid| ppid.parse::<i32>().ok());
                comm == name && ppid == Some(parent)
            })
        })
        .collect()
}

/// Whether a process ran and has not ended: one whose state is not `Z`, since an orphan stays a zombie until whatever
/// adopted it reaps it.
fn running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next())
            .is_some_and(|state| state != 'Z' && state != 'X')
    })
}

/// Sends `signal` to `pid`.
fn send(pid: i32, signal: Signal) {
    rustix::process::kill_process(Pid::from_raw(pid).expect("a pid"), signal).expect("the signal is delivered");
}

/// Waits for the session to exit within `within` of `sent`, and checks that it exited 0.
#[track_caller]
fn assert_exits_cleanly(session: &mut Gnoblin, what: &str, sent: Instant, within: Duration) {
    let left = within.saturating_sub(sent.elapsed());
    let Some(status) = session.wait_exit(left) else {
        panic!("{what} still ran {within:?} after the signal:\n{}", session.log_text());
    };
    assert_eq!(
        status.code(),
        Some(0),
        "{what} ended {status} after {:?}:\n{}",
        sent.elapsed(),
        session.log_text()
    );
}

/// Checks that none of `files` is left, that `display` was let go, and that none of `pids` still runs, waiting for the
/// processes.
#[track_caller]
fn assert_nothing_left(session: &Gnoblin, files: &[PathBuf], display: XDisplay, pids: &[(&str, i32)]) {
    display.assert_released(session);
    for file in files {
        assert!(
            std::fs::symlink_metadata(file).is_err(),
            "{} outlived the session:\n{}",
            file.display(),
            session.log_text()
        );
    }
    let deadline = Instant::now() + ENDED_WITHIN;
    loop {
        let left: Vec<&(&str, i32)> = pids.iter().filter(|(_, pid)| running(*pid)).collect();
        if left.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "these outlived the session: {left:?}\n{}",
            session.log_text()
        );
        std::thread::sleep(POLL);
    }
}

/// The compositor alone, stopped by `signal`: it exits 0 within its stop time, its plugins stop, and nothing it made or
/// started is left.
fn a_compositor_stopped_by(signal: Signal) {
    let Some(Session { mut session, _prefix }) = start(Launch::compositor(&[])) else {
        return;
    };
    let compositor = i32::try_from(session.pid()).expect("a pid");
    let sleeper = logged_pid(&mut session, "autostart: started sleeper (");
    let display = XDisplay::of(&mut session, compositor);
    let xwayland = children_named(compositor, "Xwayland");
    assert_eq!(xwayland.len(), 1, "one Xwayland serves the session: {xwayland:?}");
    let files = runtime_sockets(&session);
    for file in files.iter().chain(&[display.socket()]) {
        assert!(file.exists(), "{} is there while the session runs", file.display());
    }
    let sent = Instant::now();
    send(compositor, signal);
    assert_exits_cleanly(&mut session, "the compositor", sent, STOP_TIME);
    assert!(
        session.log_text().contains("the in-process plugin is stopped"),
        "the plugins were not stopped:\n{}",
        session.log_text()
    );
    assert_nothing_left(
        &session,
        &files,
        display,
        &[("sleeper", sleeper), ("Xwayland", xwayland[0])],
    );
}

#[test]
fn a_compositor_stopped_by_sigterm_exits_cleanly_and_leaves_nothing_behind() {
    a_compositor_stopped_by(Signal::TERM);
}

#[test]
fn a_compositor_stopped_by_sigint_exits_cleanly_and_leaves_nothing_behind() {
    a_compositor_stopped_by(Signal::INT);
}

#[test]
fn a_compositor_stopped_by_sighup_exits_cleanly_and_leaves_nothing_behind() {
    a_compositor_stopped_by(Signal::HUP);
}

/// The guardian's stop sends the compositor `SIGTERM` and kills it when its stop grace runs out. With the shipped grace the
/// compositor stops in time, and the session leaves nothing behind.
#[test]
fn a_session_the_guardian_stops_leaves_no_x_display_behind() {
    let Some(Session { mut session, _prefix }) = start(Launch::guardian(&[]).with_shipped_numbers()) else {
        return;
    };
    let compositor = logged_pid(&mut session, "started compositor (");
    let sleeper = logged_pid(&mut session, "autostart: started sleeper (");
    let display = XDisplay::of(&mut session, compositor);
    let files = runtime_sockets(&session);
    let guardian = i32::try_from(session.pid()).expect("a pid");
    let sent = Instant::now();
    send(guardian, Signal::TERM);
    assert_exits_cleanly(&mut session, "the guardian", sent, PATIENCE);
    let log = session.log_text();
    assert!(
        !log.contains("compositor did not stop within"),
        "the guardian had to kill the compositor:\n{log}"
    );
    assert_nothing_left(
        &session,
        &files,
        display,
        &[("compositor", compositor), ("sleeper", sleeper)],
    );
}
