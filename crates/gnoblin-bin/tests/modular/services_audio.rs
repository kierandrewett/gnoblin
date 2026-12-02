//! Example 41 run for real from the three languages against a private PipeWire: the shipped binary serving a shell that binds volume keys
//! on the services library's `audio`, with a `pipewire` daemon of its own (`PIPEWIRE_RUNTIME_DIR`) that holds two null sinks and the
//! `default` metadata object. No session manager runs: the test writes `default.audio.sink` itself, as WirePlumber would.
//!
//! What is asserted is what PipeWire holds after the shell's writes, read back with `pw-dump`, and what the shell logs:
//!
//! 1. the shell reads both sinks at full volume, unmuted;
//! 2. the test makes `gnoblin-test-a` the default and the shell is told (`default_changed`);
//! 3. `Super+Down` lowers its volume one step: the node's `channelVolumes` are the cube of 0.95 on both channels;
//! 4. `Super+m` mutes it: the node's `mute` is true;
//! 5. `Super+n` makes the next output the default: `audio.set_default`'s operation succeeds and the `default` metadata's
//!    `default.configured.audio.sink` names `gnoblin-test-b`; once the test makes it the default the shell is told;
//! 6. the script shells are reloaded: the new generation reads the graph at once (the client kept its connection, so no `starting`),
//!    with what the old one wrote, and its own binding writes too.
//!
//! The suite needs the `pipewire`, `pw-dump` and `pw-metadata` programs. Without `pipewire` each test says so on stderr and returns.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gnoblin_service_testkit::Bus;
use serde_json::Value;

use crate::support::native_shell::{
    Gnoblin, Home, KEY_DOWN, KEY_M, KEY_N, Launch, Typist, services_shells, staged_library_path,
};
use crate::{first_after, save_again, services_script};

/// A minimal daemon: the native protocol, the access check that lets a local client in, the adapter that makes the null sinks, the
/// metadata and link factories, a `default` metadata object and two stereo null sinks.
const DAEMON_CONFIG: &str = r#"
context.properties = {
    core.daemon = true
    core.name = pipewire-0
    support.dbus = false
    mem.allow-mlock = false
}
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-access }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-link-factory }
]
context.objects = [
    { factory = metadata args = { metadata.name = default } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink
        node.name = gnoblin-test-a
        node.description = "Test sink A"
        media.class = Audio/Sink
        audio.position = [ FL FR ]
        object.linger = true
    } }
    { factory = adapter args = {
        factory.name = support.null-audio-sink
        node.name = gnoblin-test-b
        node.description = "Test sink B"
        media.class = Audio/Sink
        audio.position = [ FL FR ]
        object.linger = true
    } }
]
"#;

/// How long a write may take to reach PipeWire.
const SETTLE: Duration = Duration::from_secs(10);

/// A private PipeWire daemon, stopped when dropped.
struct PipeWire {
    dir: tempfile::TempDir,
    daemon: Child,
}

impl PipeWire {
    /// The daemon, once its socket is there; none when the `pipewire` program is not installed.
    fn start() -> Option<PipeWire> {
        if Command::new("pipewire").arg("--version").output().is_err() {
            eprintln!(
                "skipping: the `pipewire` program is not on PATH, so the services audio suite cannot run a daemon (install pipewire and pipewire-bin)"
            );
            return None;
        }
        let dir = tempfile::tempdir().expect("a runtime directory for PipeWire");
        let config = dir.path().join("daemon.conf");
        std::fs::write(&config, DAEMON_CONFIG).expect("the daemon's configuration");
        let daemon = Command::new("pipewire")
            .arg("-c")
            .arg(&config)
            .env("PIPEWIRE_RUNTIME_DIR", dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("pipewire starts");
        let pipewire = PipeWire { dir, daemon };
        pipewire.wait("the daemon serves both sinks", |pipewire| {
            pipewire.node("gnoblin-test-b").is_some() && pipewire.metadata_present()
        });
        Some(pipewire)
    }

    fn runtime_dir(&self) -> &str {
        self.dir.path().to_str().expect("a UTF-8 path")
    }

    /// Runs a PipeWire tool against the daemon and returns what it printed.
    fn tool(&self, program: &str, args: &[&str]) -> String {
        let output = Command::new("timeout")
            .arg("10")
            .arg(program)
            .args(args)
            .env("PIPEWIRE_RUNTIME_DIR", self.dir.path())
            .stdin(Stdio::null())
            .output()
            .unwrap_or_else(|error| panic!("{program} runs: {error}"));
        // `pw-metadata` says what it found on stderr and the keys on stdout; `pw-dump` writes only JSON to stdout.
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        if program != "pw-dump" {
            text.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        text
    }

    /// Every object `pw-dump` lists.
    fn dump(&self) -> Vec<Value> {
        serde_json::from_str(&self.tool("pw-dump", &[])).unwrap_or_default()
    }

    /// The node named `name`, as `pw-dump` shows it.
    fn node(&self, name: &str) -> Option<Value> {
        self.dump()
            .into_iter()
            .find(|object| object["info"]["props"]["node.name"] == name)
    }

    /// Whether the `default` metadata is there. `pw-dump` leaves out a metadata object the daemon's configuration made, so
    /// `pw-metadata` is asked.
    fn metadata_present(&self) -> bool {
        self.tool("pw-metadata", &["-n", "default"])
            .contains("Found \"default\" metadata")
    }

    /// The linear channel volumes and the mute of node `name`'s `Props`.
    fn props(&self, name: &str) -> (Vec<f64>, bool) {
        let node = self.node(name).unwrap_or_else(|| panic!("PipeWire has no node {name}"));
        let props = node["info"]["params"]["Props"]
            .as_array()
            .and_then(|params| params.iter().find(|param| param.get("channelVolumes").is_some()))
            .cloned()
            .unwrap_or(Value::Null);
        let volumes = props["channelVolumes"]
            .as_array()
            .map(|volumes| volumes.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        (volumes, props["mute"].as_bool().unwrap_or(false))
    }

    /// The `name` the `default` metadata's `key` holds: `pw-metadata` prints each key as
    /// `update: id:0 key:'<key>' value:'<json>' type:'<type>'`.
    fn default_name(&self, key: &str) -> Option<String> {
        let listing = self.tool("pw-metadata", &["-n", "default"]);
        let needle = format!("key:'{key}' value:'");
        let line = listing.lines().find(|line| line.contains(&needle))?;
        let value = line.split_once(&needle)?.1.split_once("' type:")?.0;
        serde_json::from_str::<Value>(value).ok()?["name"]
            .as_str()
            .map(str::to_owned)
    }

    /// The session manager's part: makes the sink `name` the default output.
    fn make_default(&self, name: &str) {
        self.tool(
            "pw-metadata",
            &[
                "-n",
                "default",
                "0",
                "default.audio.sink",
                &format!("{{\"name\":\"{name}\"}}"),
                "Spa:String:JSON",
            ],
        );
    }

    #[track_caller]
    fn wait(&self, what: &str, check: impl Fn(&PipeWire) -> bool) {
        let deadline = Instant::now() + SETTLE;
        while !check(self) {
            assert!(Instant::now() < deadline, "PipeWire never got there: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for PipeWire {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// Whether two linear volumes are the same to the precision PipeWire's `f32` keeps.
fn same_volume(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-4
}

/// The environment the session runs with: the private daemon, and a private session bus so the privacy client reads no other session's.
fn environment<'a>(pipewire: &'a PipeWire, bus: &'a Bus) -> [(&'static str, &'a str); 2] {
    [
        ("PIPEWIRE_RUNTIME_DIR", pipewire.runtime_dir()),
        ("DBUS_SESSION_BUS_ADDRESS", bus.address()),
    ]
}

/// Steps 1 to 5 of the module's list, then (with `reload`) step 6.
#[track_caller]
fn assert_the_volume_keys_write_to_pipewire(session: &mut Gnoblin, pipewire: &PipeWire, reload: Option<&dyn Fn()>) {
    session.wait_log("the shell read both sinks", |line| {
        line.contains("audio ")
            && line.contains("available=true")
            && line.contains("gnoblin-test-a:1:false")
            && line.contains("gnoblin-test-b:1:false")
    });
    pipewire.make_default("gnoblin-test-a");
    session.wait_log("the shell was told the default", |line| {
        line.contains("audio default_changed: output gnoblin-test-a")
    });

    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_DOWN);
    session.wait_log("Super+Down lowered the volume", |line| {
        line.contains("audio volume: gnoblin-test-a 0.95")
    });
    let lowered = 0.95_f64.powi(3);
    pipewire.wait("the volume reached the node's Props", |pipewire| {
        let (volumes, _) = pipewire.props("gnoblin-test-a");
        volumes.len() == 2 && volumes.iter().all(|volume| same_volume(*volume, lowered))
    });

    typist.super_plus(KEY_M);
    session.wait_log("Super+m muted the default", |line| {
        line.contains("audio muted: gnoblin-test-a true")
    });
    pipewire.wait("the mute reached the node's Props", |pipewire| {
        pipewire.props("gnoblin-test-a").1
    });

    typist.super_plus(KEY_N);
    session.wait_log("the default request succeeded", |line| {
        line.contains("audio default set: ok")
    });
    assert_eq!(
        pipewire.default_name("default.configured.audio.sink").as_deref(),
        Some("gnoblin-test-b"),
        "set_default writes the configured default"
    );
    pipewire.make_default("gnoblin-test-b");
    session.wait_log("the shell was told the new default", |line| {
        line.contains("audio default_changed: output gnoblin-test-b")
    });

    if let Some(reload) = reload {
        let first = first_after(session, "audio read:", reload);
        assert!(
            first.contains("available=true")
                && first.contains("gnoblin-test-a:0.95:true")
                && first.contains("default=gnoblin-test-b"),
            "a reload keeps the library's PipeWire client, so the new generation reads the graph at once: {first}"
        );
        let mut typist = Typist::connect(&session.wayland());
        typist.super_plus(KEY_M);
        session.wait_log("the new generation muted the new default", |line| {
            line.contains("audio muted: gnoblin-test-b true")
        });
        pipewire.wait("its mute reached PipeWire", |pipewire| {
            pipewire.props("gnoblin-test-b").1
        });
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_41_a_rust_shell_writes_volume_mute_and_default_to_pipewire() {
    let Some(pipewire) = PipeWire::start() else { return };
    let bus = Bus::start();
    let mut launch = Launch::compositor(&[])
        .with_arg(services_shells().audio.clone())
        .with_env("LD_LIBRARY_PATH", &staged_library_path());
    for (key, value) in environment(&pipewire, &bus) {
        launch = launch.with_env(key, value);
    }
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    assert_the_volume_keys_write_to_pipewire(&mut session, &pipewire, None);
}

/// A script shell of example 41, and a reload of it.
fn script(file: &str) {
    let Some(pipewire) = PipeWire::start() else { return };
    let bus = Bus::start();
    let (dir, mut session) = services_script("41-services-audio", file, &environment(&pipewire, &bus));
    let path = dir.path().join(file);
    let reload = || save_again(Path::new(&path));
    assert_the_volume_keys_write_to_pipewire(&mut session, &pipewire, Some(&reload));
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
}

#[test]
fn example_41_a_typescript_shell_writes_to_pipewire_and_keeps_the_client_across_a_reload() {
    script("shell.ts");
}

#[test]
fn example_41_a_python_shell_writes_to_pipewire_and_keeps_the_client_across_a_reload() {
    script("shell.py");
}
