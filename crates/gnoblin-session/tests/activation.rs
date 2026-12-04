//! The activation export against real buses (`dbus-daemon`): a bus started for the session is given the session's
//! activation environment, and a bus the session inherited from another desktop is left as it was.
//!
//! Each case runs this test binary again as the guardian would run (`as_the_guardian`), under the bus arrangement the
//! case names. The child decides with [`ActivationExport::for_this_process`], exports the rules' activation
//! environment and then asks the bus to start a service whose only job is to write down the environment it was
//! started with: that is what `xdg-desktop-portal` would be started with.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gnoblin_session::activation::{ActivationExport, Ownership};
use gnoblin_session::{EnvironmentRules, InheritedEnvironment};

/// Set in the child: the directory the dump service writes into, and the prefix the rules are built for.
const CHILD: &str = "GNOBLIN_ACTIVATION_TEST_DIR";
const PREFIX: &str = "GNOBLIN_ACTIVATION_TEST_PREFIX";
/// The desktop the bus's own environment names, which the dump shows when nothing was exported.
const HOST_DESKTOP: &str = "HostDesktop";
const TIMEOUT: Duration = Duration::from_secs(20);

/// The child half: what the guardian does at its start, then the activation of the dump service.
#[test]
fn as_the_guardian() {
    let Ok(dir) = std::env::var(CHILD) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let prefix = std::env::var(PREFIX).expect("the prefix");
    let rules = EnvironmentRules::standard(&InheritedEnvironment {
        prefix: &prefix,
        path: "/usr/bin",
        library_path: "",
        data_dirs: "/usr/share",
    });
    let mut export = ActivationExport::for_this_process();
    let exported = export.export(&rules.activation);
    println!(
        "ownership: {}",
        match export.ownership() {
            Ownership::Owned(_) => "owned",
            Ownership::Shared(_) => "shared",
        }
    );
    println!("exported: {exported:?}");
    // The service writes its environment and exits without taking its name, so the bus answers with an error once it
    // has gone; the file is what matters.
    let _ = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "10",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
            "--method",
            "org.freedesktop.DBus.StartServiceByName",
            "'org.gnoblin.ActivationDump'",
            "uint32 0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let dump = dir.join("activated.env");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dump.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The plugin creates the file before it writes the environment into it.
    std::thread::sleep(Duration::from_millis(300));
    let text = std::fs::read_to_string(&dump).unwrap_or_default();
    for line in text.lines() {
        if line.starts_with("XDG_DATA_DIRS=") || line.starts_with("XDG_CURRENT_DESKTOP=") {
            println!("activated {line}");
        }
    }
}

/// A bus configuration whose one activatable service writes its environment to `<dir>/activated.env`.
fn bus_config(dir: &Path) -> PathBuf {
    let services = dir.join("services");
    std::fs::create_dir_all(&services).expect("a services directory");
    std::fs::write(
        services.join("org.gnoblin.ActivationDump.service"),
        format!(
            "[D-BUS Service]\nName=org.gnoblin.ActivationDump\nExec=/bin/sh -c \"env > {}\"\n",
            dir.join("activated.env").display()
        ),
    )
    .expect("a service file");
    let config = dir.join("bus.conf");
    std::fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <servicedir>{}</servicedir><policy context=\"default\"><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            dir.display(),
            services.display()
        ),
    )
    .expect("a bus configuration");
    config
}

/// A scratch install prefix holding the portal configuration the install ships.
fn prefix(dir: &Path) -> PathBuf {
    let prefix = dir.join("prefix");
    let conf = prefix.join("share/xdg-desktop-portal");
    std::fs::create_dir_all(&conf).expect("a prefix");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/gnoblin-portals.conf"),
        conf.join("gnoblin-portals.conf"),
    )
    .expect("the portal configuration");
    prefix
}

/// Runs `command` (which runs [`as_the_guardian`]) to its end, at most [`TIMEOUT`], and returns what it printed.
fn run(mut command: Command) -> String {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("the child starts");
    let deadline = Instant::now() + TIMEOUT * 2;
    loop {
        if child.try_wait().expect("the child's state").is_some() {
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the child did not finish in time");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("its output")
        .read_to_string(&mut out)
        .expect("readable output");
    out
}

/// This test binary, running only [`as_the_guardian`], with the session variables a case sets and no others.
fn guardian(program: &mut Command, dir: &Path, prefix: &Path, variables: &[(&str, &str)]) {
    program
        .args(["--exact", "as_the_guardian", "--nocapture", "--test-threads=1"])
        .env(CHILD, dir)
        .env(PREFIX, prefix)
        .env("XDG_CURRENT_DESKTOP", HOST_DESKTOP);
    for name in [
        "XDG_SESSION_TYPE",
        "XDG_SESSION_DESKTOP",
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XDG_SESSION_ID",
    ] {
        program.env_remove(name);
    }
    for (name, value) in variables {
        program.env(name, value);
    }
}

/// A bus that is not this session's: a daemon that forked away from whoever started it, as a desktop's bus does.
struct HostBus {
    pid: u32,
    address: String,
}

impl HostBus {
    fn start(config: &Path) -> HostBus {
        use std::io::BufRead as _;
        // The daemon that forks keeps the output pipe open, so the two lines are read and the pipe is not waited on.
        let mut starter = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--fork", "--print-address=1", "--print-pid=1"])
            .env("XDG_CURRENT_DESKTOP", HOST_DESKTOP)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon runs");
        let mut lines = std::io::BufReader::new(starter.stdout.take().expect("its output")).lines();
        let address = lines.next().expect("an address").expect("a readable address");
        let pid = lines
            .next()
            .expect("a pid")
            .expect("a readable pid")
            .trim()
            .parse()
            .expect("a pid number");
        let _ = starter.wait();
        HostBus { pid, address }
    }
}

impl Drop for HostBus {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.pid.to_string()).status();
    }
}

fn has_dbus() -> bool {
    let found = ["dbus-daemon", "dbus-run-session", "gdbus"].iter().all(|tool| {
        Command::new("sh")
            .args(["-c", &format!("command -v {tool}")])
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    if !found {
        println!("skipping: dbus-daemon, dbus-run-session or gdbus is not installed");
    }
    found
}

#[test]
fn a_bus_started_for_the_session_is_given_the_sessions_portal_configuration() {
    if !has_dbus() {
        return;
    }
    let dir = tempfile::tempdir().expect("a directory");
    let config = bus_config(dir.path());
    let prefix = prefix(dir.path());
    let mut command = Command::new("dbus-run-session");
    command
        .arg(format!("--config-file={}", config.display()))
        .arg("--")
        .arg(std::env::current_exe().expect("this test binary"));
    guardian(
        &mut command,
        dir.path(),
        &prefix,
        &[("WAYLAND_DISPLAY", "host-wayland-0")],
    );
    let out = run(command);
    assert!(out.contains("ownership: owned"), "{out}");
    assert!(out.contains("exported: Ok(true)"), "{out}");
    assert!(out.contains("activated XDG_CURRENT_DESKTOP=Gnoblin"), "{out}");
    let data_dirs = format!("activated XDG_DATA_DIRS={}/share:", prefix.display());
    assert!(
        out.contains(&data_dirs),
        "the portal looks in the prefix's share: {out}"
    );
    assert!(prefix.join("share/xdg-desktop-portal/gnoblin-portals.conf").is_file());
}

#[test]
fn a_nested_session_on_an_inherited_bus_leaves_it_alone() {
    if !has_dbus() {
        return;
    }
    let dir = tempfile::tempdir().expect("a directory");
    let config = bus_config(dir.path());
    let prefix = prefix(dir.path());
    let host = HostBus::start(&config);
    let mut command = Command::new(std::env::current_exe().expect("this test binary"));
    guardian(
        &mut command,
        dir.path(),
        &prefix,
        &[
            ("DBUS_SESSION_BUS_ADDRESS", &host.address),
            ("WAYLAND_DISPLAY", "host-wayland-0"),
        ],
    );
    let out = run(command);
    assert!(out.contains("ownership: shared"), "{out}");
    assert!(out.contains("exported: Ok(false)"), "{out}");
    assert!(
        out.contains(&format!("activated XDG_CURRENT_DESKTOP={HOST_DESKTOP}")),
        "{out}"
    );
    assert!(
        !out.contains(&prefix.display().to_string()),
        "the bus kept its own XDG_DATA_DIRS: {out}"
    );
}

#[test]
fn a_drm_session_on_another_desktops_bus_leaves_it_alone() {
    if !has_dbus() {
        return;
    }
    let dir = tempfile::tempdir().expect("a directory");
    let config = bus_config(dir.path());
    let prefix = prefix(dir.path());
    let host = HostBus::start(&config);
    let mut command = Command::new(std::env::current_exe().expect("this test binary"));
    // Started from a terminal of a GNOME login with the DRM backend forced: that login's bus and session variables.
    guardian(
        &mut command,
        dir.path(),
        &prefix,
        &[
            ("DBUS_SESSION_BUS_ADDRESS", &host.address),
            ("GNOBLIN_BACKEND", "drm"),
            ("XDG_SESSION_TYPE", "wayland"),
            ("XDG_SESSION_DESKTOP", "gnome"),
            ("XDG_SESSION_ID", "2"),
        ],
    );
    let out = run(command);
    assert!(out.contains("ownership: shared"), "{out}");
    assert!(out.contains("exported: Ok(false)"), "{out}");
    assert!(
        out.contains(&format!("activated XDG_CURRENT_DESKTOP={HOST_DESKTOP}")),
        "{out}"
    );
    assert!(
        !out.contains(&prefix.display().to_string()),
        "the bus kept its own XDG_DATA_DIRS: {out}"
    );
}
