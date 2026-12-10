//! A program the desktop starts gets the session's display and none of the compositor's descriptors.
//!
//! The compositor is started the way the guardian starts it: its environment names the host's displays (a nested session's
//! `WAYLAND_DISPLAY` is the parent compositor's, and `DISPLAY` may be the host's X server), and it inherits the guardian's
//! control socket and the report pipe, named by `GNOBLIN_IPC_CONTROL_FD` and `GNOBLIN_READY_FD`. A program a plugin starts
//! through the plugin host's `Processes` (the launcher, `spawn`, `plugin`) must reach this session's Wayland socket, not the
//! host's, must not see a host `DISPLAY`, and must hold no descriptor but its standard streams: a terminal that kept the
//! guardian's control socket could hand the compositor privileged connections.
//!
//! The variables and the descriptors belong to the whole process, so the session runs in a child process: this test binary
//! again, run for this one test with [`SESSION_DIR`] set. The test plays the guardian: it makes the pipe and the socket pair,
//! hands the compositor its ends for that one exec, reads the ready report, and then tells the session to start the program.
//!
//! The failure this prevents (`gnoblin-7kvm`, the 2026-12-03 human-input run, B2): a terminal the launcher started opened on
//! the host compositor, because it was given the compositor's own `WAYLAND_DISPLAY`, and it held descriptors 6 and 9.

mod support;

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::os::fd::{AsFd, AsRawFd as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use gnoblin_plugin_host::process::{Processes, SpawnOptions};
use support::Session;

/// The variable that makes this test binary the session: the directory the test and the session share.
const SESSION_DIR: &str = "GNOBLIN_TEST_CHILDREN_SESSION";

/// The host display a nested compositor is started with.
const HOST_WAYLAND: &str = "host-wayland-1";

/// The host's X display.
const HOST_X11: &str = ":4242";

/// How long either side waits for the other.
const PATIENCE: Duration = Duration::from_secs(30);

/// Waits for `path` to exist.
fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + PATIENCE;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Clears close-on-exec on `fd`, so the next exec hands it down, and returns its number: the guardian's `inheritable`.
fn inheritable(fd: impl AsFd) -> i32 {
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()).expect("close-on-exec is cleared");
    fd.as_fd().as_raw_fd()
}

/// The session side: a compositor that adopted the guardian's descriptors, and a program started through `Processes` once
/// the test says the ready report arrived. What the program was given is read from `/proc`, while it runs, so no plugin's
/// own descriptors (a saved stream, a script) are counted as the program's.
fn serve(directory: &Path) {
    let guardian = gnoblin_compositor::guardian_from_environment()
        .expect("the control socket is adopted")
        .expect("the guardian passed a control socket");
    let session = Session::start_configured(None, |config| config.guardian = Some(guardian));
    std::fs::write(
        directory.join("session"),
        format!(
            "{}\n{}\n",
            session
                .wayland()
                .file_name()
                .expect("the socket has a name")
                .to_string_lossy(),
            session.socket().display()
        ),
    )
    .expect("the session's names");
    wait_for_file(&directory.join("go"));
    let mut processes = Processes::default();
    let started = processes
        .spawn(&["sleep".to_owned(), "30".to_owned()], &SpawnOptions::default())
        .expect("the program starts");
    // The spawn returns once the program is exec'd, so `/proc` shows the program and not the process that forked it.
    let proc = PathBuf::from(format!("/proc/{}", started.pid));
    let environment = std::fs::read(proc.join("environ")).expect("the program's environment");
    let environment: String = environment
        .split(|byte| *byte == 0)
        .map(|entry| format!("{}\n", String::from_utf8_lossy(entry)))
        .collect();
    let descriptors: String = settled_descriptors(&proc)
        .iter()
        .map(|(number, target)| format!("{number} -> {target}\n"))
        .collect();
    processes.kill(started.id, "kill").expect("the program is stopped");
    std::fs::write(directory.join("env"), environment).expect("the environment is kept");
    std::fs::write(directory.join("fds"), descriptors).expect("the descriptors are kept");
    session.stop().expect("the session stops");
}

/// The descriptors of the process at `proc` (`/proc/<pid>`), as `(number, target)`, once they have settled.
///
/// A program the test reads just after its `exec` is still being loaded: the dynamic loader opens a library (`libc.so.6`)
/// as descriptor 3 and closes it again, and a read can catch it, or catch its number with the file already gone. What the
/// program inherited stays open, so the list is read until two reads agree and every entry still resolves.
fn settled_descriptors(proc: &Path) -> Vec<(u32, String)> {
    let read = || -> Vec<(u32, std::io::Result<PathBuf>)> {
        let mut descriptors: Vec<_> = std::fs::read_dir(proc.join("fd"))
            .expect("the program's descriptors")
            .map(|entry| {
                let entry = entry.expect("a descriptor");
                let number = entry
                    .file_name()
                    .to_string_lossy()
                    .parse()
                    .expect("a descriptor number");
                (number, std::fs::read_link(entry.path()))
            })
            .collect();
        descriptors.sort_by_key(|(number, _)| *number);
        descriptors
    };
    let shown = |descriptors: Vec<(u32, std::io::Result<PathBuf>)>| -> Vec<(u32, String)> {
        descriptors
            .into_iter()
            .map(|(number, target)| {
                (
                    number,
                    target.map_or_else(|error| error.to_string(), |path| path.display().to_string()),
                )
            })
            .collect()
    };
    let deadline = Instant::now() + PATIENCE;
    let mut last = shown(read());
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let now = read();
        let resolved = now.iter().all(|(_, target)| target.is_ok());
        let now = shown(now);
        if (resolved && now == last) || Instant::now() > deadline {
            return now;
        }
        last = now;
    }
}

/// The variables a `NAME=value` list holds.
fn variables(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// The descriptors above standard error a `N -> target` list holds.
fn extra_descriptors(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| {
            line.split_once(" -> ")
                .and_then(|(number, _)| number.parse::<u32>().ok())
                .is_some_and(|number| number > 2)
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_program_the_plugin_starts_gets_the_sessions_display_and_none_of_the_compositors_descriptors() {
    if let Some(directory) = std::env::var_os(SESSION_DIR) {
        serve(Path::new(&directory));
        return;
    }
    let directory = tempfile::tempdir().expect("a directory");
    let shared: PathBuf = directory.path().to_owned();

    // The guardian's report pipe and control socket, inheritable for the one exec that starts the session.
    let (report, report_end) = std::io::pipe().expect("a pipe");
    let (control, control_end) = rustix::net::socketpair(
        rustix::net::AddressFamily::UNIX,
        rustix::net::SocketType::SEQPACKET,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )
    .expect("a control socket pair");
    let mut command = Command::new(std::env::current_exe().expect("this test binary"));
    command
        .args([
            "a_program_the_plugin_starts_gets_the_sessions_display_and_none_of_the_compositors_descriptors",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(SESSION_DIR, &shared)
        .env("WAYLAND_DISPLAY", HOST_WAYLAND)
        .env("DISPLAY", HOST_X11)
        .env(
            gnoblin_client::report::READY_VARIABLE,
            inheritable(&report_end).to_string(),
        )
        .env(
            gnoblin_client::privilege::CONTROL_VARIABLE,
            inheritable(&control_end).to_string(),
        );
    let mut child = command.spawn().expect("the session starts");
    drop(report_end);
    drop(control_end);

    // The ready report, and with it the variables the session published to the guardian.
    let mut published = BTreeMap::new();
    let mut lines = BufReader::new(report).lines();
    let mut ready = false;
    for line in lines.by_ref() {
        let line = line.expect("a report line");
        if line == gnoblin_client::report::READY {
            ready = true;
            continue;
        }
        if ready && line.is_empty() {
            break;
        }
        if ready && let Some((key, value)) = line.split_once('=') {
            published.insert(key.to_owned(), value.to_owned());
        }
    }
    assert!(ready, "the session sent no ready report");
    std::fs::write(shared.join("go"), "").expect("the go-ahead");

    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait().expect("the session's state") {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("the session did not end");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(control);
    drop(lines);
    assert!(status.success(), "the session failed: {status}");

    let names = std::fs::read_to_string(shared.join("session")).expect("the session's names");
    let mut names = names.lines();
    let display = names.next().expect("the display name").to_owned();
    let ipc = names.next().expect("the IPC socket").to_owned();
    assert_eq!(published.get("WAYLAND_DISPLAY"), Some(&display), "{published:?}");

    let environment = variables(&std::fs::read_to_string(shared.join("env")).expect("the program's environment"));
    assert_eq!(
        environment.get("WAYLAND_DISPLAY"),
        Some(&display),
        "the program reaches the session's Wayland socket, not the host's {HOST_WAYLAND}"
    );
    assert_eq!(
        environment.get("DISPLAY"),
        None,
        "the session runs no X server, so the program is given no DISPLAY (the host's was {HOST_X11})"
    );
    assert_eq!(environment.get("GNOBLIN_IPC_SOCKET"), Some(&ipc));
    for variable in [
        gnoblin_client::report::READY_VARIABLE,
        gnoblin_client::privilege::CONTROL_VARIABLE,
        gnoblin_client::privilege::FD_VARIABLE,
    ] {
        assert_eq!(
            environment.get(variable),
            None,
            "{variable} names a descriptor of the compositor's"
        );
    }
    let descriptors = std::fs::read_to_string(shared.join("fds")).expect("the program's descriptors");
    assert_eq!(
        extra_descriptors(&descriptors),
        Vec::<String>::new(),
        "the program holds only its standard streams:\n{descriptors}"
    );
}
