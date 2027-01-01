//! What a frame costs on the devkit's path, the devkit and the session together: a measurement, not a check.
//!
//! The devkit's window is the session's display, so the CPU of a frame is spent twice: by the session, which draws the frame
//! and hands it over the devkit link (a copy into a GPU buffer, or the frame's bytes in a file), and by the devkit, which
//! imports or uploads it and paints its window. This starts the `gnoblin-devkit` binary in a host compositor (Sway, headless:
//! `scripts/frame-cost.py devkit` starts one) with the session's renderer under test, runs a client in the session that
//! redraws a small rectangle on each frame callback, and reads over a fixed span
//!
//! - the CPU time of the devkit process and of the session's compositor, each summed over its threads from `schedstat`;
//! - the frames the client was called back for, which is the frames the session drew with its window in them;
//! - the damage of each frame, from the debug lines `a frame was drawn` the session logs (a second run of the scenario
//!   reads them; the first logs at `info`, so its CPU holds no logging).
//!
//! The host's headless renderer has no GPU, so the devkit's window takes its frames in memory unless the host offers a
//! GPU buffer path: the line `renderer` says which kind of frames the session sent.
//!
//! Every test is ignored: it needs a running Sway (`GNOBLIN_HOST_SOCKET`, `SWAYSOCK`). `GNOBLIN_FRAME_COST_RENDERER`,
//! `GNOBLIN_FRAME_COST_SCENARIOS` and `GNOBLIN_FRAME_COST_SECONDS` are read as in `gnoblin-bin`'s `frame_cost` test, and
//! each result is one line `frame-cost-devkit {json}`.

mod support;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gnoblin_devkit::launch;
use gnoblin_devkit::link::DevkitLink;
use support::{TestClient, prefix};

/// How long a test waits for a state before it fails.
const PATIENCE: Duration = Duration::from_secs(60);

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(50);

/// How long a scenario runs before its span, unmeasured.
const WARM_UP: Duration = Duration::from_secs(3);

/// The rectangle of its picture the client redraws on every frame.
const REDRAWN: (i32, i32, i32, i32) = (80, 60, 48, 48);

/// The scenarios: a name, and what the session's `config.kdl` adds.
const SCENARIOS: [(&str, &str); 3] = [
    ("idle", ""),
    ("client-redraw", ""),
    (
        "colour-matrix-client-redraw",
        "night-light {\n    temperature 3400\n    from \"00:00\"\n    to \"23:59\"\n    transition 0\n}\n",
    ),
];

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

/// The host's socket, or a failed test that says how to start one.
fn host_socket() -> PathBuf {
    let named = std::env::var("GNOBLIN_HOST_SOCKET")
        .expect("GNOBLIN_HOST_SOCKET names the host: run scripts/frame-cost.py devkit");
    let path = PathBuf::from(&named);
    if path.is_absolute() {
        path
    } else {
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR")).join(named)
    }
}

/// The nanoseconds process `pid`'s threads have run on a CPU.
fn cpu_ns(pid: u32) -> u64 {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("schedstat")).ok())
        .filter_map(|text| text.split_whitespace().next()?.parse::<u64>().ok())
        .sum()
}

/// The compositor process of the session the devkit `devkit` started: the descendant that runs `--role compositor`.
fn compositor_of(devkit: u32) -> Option<u32> {
    launch::descendants(Path::new("/proc"), devkit).into_iter().find(|pid| {
        std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|bytes| {
            let words: Vec<&[u8]> = bytes.split(|byte| *byte == 0).collect();
            words
                .windows(2)
                .any(|pair| pair[0] == b"--role" && pair[1] == b"compositor")
        })
    })
}

/// What one run of a scenario came to.
#[derive(Default)]
struct Reading {
    seconds: f64,
    frames: u64,
    devkit_cpu_ns: u64,
    compositor_cpu_ns: u64,
    logged_frames: u64,
    damage_px: u64,
    output_px: u64,
}

/// The number after `name=` in a log line.
fn field(text: &str, name: &str) -> Option<u64> {
    let start = text.find(&format!("{name}="))? + name.len() + 1;
    text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

fn run(renderer: &str, scenario: (&str, &str), span: Duration, logged: bool) -> Reading {
    let (name, extra) = scenario;
    let home = tempfile::Builder::new()
        .prefix("gnoblin-devkit-cost-")
        .tempdir()
        .expect("a home");
    let root = home.path();
    let config = root.join("config.kdl");
    std::fs::write(&config, extra).expect("config.kdl");
    let log = root.join("devkit.log");
    let output = std::fs::File::create(&log).expect("the devkit's log");
    let mut child: Child = Command::new(env!("CARGO_BIN_EXE_gnoblin-devkit"))
        .arg("--gnoblin")
        .arg(prefix().join("bin/gnoblin"))
        .args(["--renderer", renderer, "--size", "640x400", "--config"])
        .arg(&config)
        .env("WAYLAND_DISPLAY", host_socket())
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        // As in `tests/host_window.rs`: the target directory on `LD_LIBRARY_PATH` would hide the prefix's libraries.
        .env("LD_LIBRARY_PATH", "")
        .env("GNOBLIN_LOG", if logged { "wayland:debug,info" } else { "info" })
        .stdin(Stdio::null())
        .stdout(output.try_clone().expect("the log twice"))
        .stderr(output)
        .spawn()
        .expect("gnoblin-devkit starts");
    let log_text = || std::fs::read_to_string(&log).unwrap_or_default();
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR"))
        .join(format!("gnoblin-devkit-{}-0", child.id()));
    let deadline = Instant::now() + PATIENCE;
    while !runtime.join("ipc.sock").exists() {
        assert!(Instant::now() < deadline, "the session never served\n{}", log_text());
        std::thread::sleep(POLL);
    }
    let mut link = DevkitLink::connect(&runtime.join("ipc.sock"), config)
        .unwrap_or_else(|error| panic!("the test connects to the session: {error}\n{}", log_text()));
    let first = link
        .wait_for("the first output", PATIENCE, |link| link.outputs().into_iter().next())
        .unwrap_or_else(|error| panic!("{error}\n{}", log_text()));
    let client = if name == "idle" {
        TestClient::start(&runtime.join(launch::WAYLAND_SOCKET_NAME), "frame-cost")
    } else {
        TestClient::start_animated_region(&runtime.join(launch::WAYLAND_SOCKET_NAME), "frame-cost", REDRAWN)
    };
    let compositor = loop {
        if let Some(pid) = compositor_of(child.id()) {
            break pid;
        }
        assert!(Instant::now() < deadline, "no compositor process\n{}", log_text());
        std::thread::sleep(POLL);
    };
    std::thread::sleep(WARM_UP);
    let (frames_before, devkit_before, compositor_before, offset, started) = (
        client.frames(),
        cpu_ns(child.id()),
        cpu_ns(compositor),
        log_text().len(),
        Instant::now(),
    );
    std::thread::sleep(span);
    let (frames_after, devkit_after, compositor_after, ended) =
        (client.frames(), cpu_ns(child.id()), cpu_ns(compositor), Instant::now());
    let text = log_text();
    let mut reading = Reading {
        seconds: ended.duration_since(started).as_secs_f64(),
        frames: frames_after.saturating_sub(frames_before),
        devkit_cpu_ns: devkit_after.saturating_sub(devkit_before),
        compositor_cpu_ns: compositor_after.saturating_sub(compositor_before),
        output_px: u64::from(first.width) * u64::from(first.height),
        ..Reading::default()
    };
    for line in text.get(offset..).unwrap_or_default().lines() {
        if line.contains("a frame was drawn") {
            reading.logged_frames += 1;
            reading.damage_px += field(line, "damage_px").unwrap_or(0);
        }
    }
    if let Some(pid) = i32::try_from(child.id()).ok().and_then(rustix::process::Pid::from_raw) {
        // TERM stops the devkit's session (`launch::stop_sessions_on_signals`).
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let _ = child.wait();
    reading
}

#[test]
#[ignore = "a measurement that needs a running Sway: scripts/frame-cost.py devkit"]
fn frame_cost() {
    let renderer = setting("GNOBLIN_FRAME_COST_RENDERER", "software");
    let span = Duration::from_secs(
        setting("GNOBLIN_FRAME_COST_SECONDS", "8")
            .parse()
            .expect("GNOBLIN_FRAME_COST_SECONDS is a number of seconds"),
    );
    let wanted = setting("GNOBLIN_FRAME_COST_SCENARIOS", "");
    let names: Vec<&str> = wanted.split(',').filter(|name| !name.is_empty()).collect();
    for scenario in SCENARIOS {
        if !names.is_empty() && !names.contains(&scenario.0) {
            continue;
        }
        let timed = run(&renderer, scenario, span, false);
        let logged = run(&renderer, scenario, span, true);
        let frames = timed.frames.max(1) as f64;
        let logged_frames = logged.logged_frames.max(1) as f64;
        let per_frame = |nanoseconds: u64| nanoseconds as f64 / 1e6 / frames;
        let percent = |nanoseconds: u64| nanoseconds as f64 / 1e9 / timed.seconds * 100.0;
        println!(
            "frame-cost-devkit {{\"renderer\":\"{renderer}\",\"scenario\":\"{}\",\"seconds\":{:.1},\"frames\":{},\
             \"devkit_cpu_ms_per_frame\":{:.2},\"devkit_cpu_percent\":{:.1},\
             \"compositor_cpu_ms_per_frame\":{:.2},\"compositor_cpu_percent\":{:.1},\
             \"logged_frames\":{},\"damage_px_per_frame\":{:.0},\"output_px\":{}}}",
            scenario.0,
            timed.seconds,
            timed.frames,
            per_frame(timed.devkit_cpu_ns),
            percent(timed.devkit_cpu_ns),
            per_frame(timed.compositor_cpu_ns),
            percent(timed.compositor_cpu_ns),
            logged.logged_frames,
            logged.damage_px as f64 / logged_frames,
            timed.output_px,
        );
    }
}
