//! Example 40 run for real from the three languages: the shipped binary serving a shell that reads the battery from the services
//! library, with a fake UPower on a private bus that stands for the system bus (`DBUS_SYSTEM_BUS_ADDRESS`).
//!
//! What is asserted is what each shell logs: the battery as the fake serves it, a change of the charge told as `changed` with the new
//! value, and `available` going false with `not-running` when the fake leaves the bus. The script shells are also reloaded: the new
//! generation reads the battery at once, as the library's client still has it (no `starting`, so no new connection), and is told the
//! next change.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use futures_lite::future::block_on;
use gnoblin_service_testkit::Bus;
use zbus::Connection;
use zbus::connection::Builder;

use crate::support::native_shell::{Gnoblin, Home, Launch, Start, repo_root, staged_library_path, start_script};
use crate::{copy_example, serving};

const MANAGER_PATH: &str = "/org/freedesktop/UPower";
const DEVICE_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

struct FakeManager {
    on_battery: bool,
}

#[zbus::interface(name = "org.freedesktop.UPower")]
impl FakeManager {
    #[zbus(property)]
    fn on_battery(&self) -> bool {
        self.on_battery
    }
}

struct FakeDevice {
    percentage: f64,
}

#[zbus::interface(name = "org.freedesktop.UPower.Device")]
impl FakeDevice {
    #[zbus(property)]
    fn is_present(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn percentage(&self) -> f64 {
        self.percentage
    }

    /// Discharging.
    #[zbus(property)]
    fn state(&self) -> u32 {
        2
    }

    #[zbus(property)]
    fn time_to_empty(&self) -> i64 {
        3600
    }

    #[zbus(property)]
    fn time_to_full(&self) -> i64 {
        0
    }
}

/// A fake UPower on `bus`: on battery, a present battery at 50 %, discharging, an hour left.
fn fake_upower(bus: &Bus) -> Connection {
    block_on(
        Builder::address(bus.address())
            .name("org.freedesktop.UPower")
            .serve_at(MANAGER_PATH, FakeManager { on_battery: true })
            .serve_at(DEVICE_PATH, FakeDevice { percentage: 50.0 })
            .build(),
    )
    .expect("the fake UPower serves")
}

/// The fake's battery charge becomes `percentage`, and it says so (`PropertiesChanged`).
fn set_percentage(upower: &Connection, percentage: f64) {
    block_on(async {
        let device = upower
            .object_server()
            .interface::<_, FakeDevice>(DEVICE_PATH)
            .await
            .expect("the fake's device");
        device.get_mut().await.percentage = percentage;
        device
            .get()
            .await
            .percentage_changed(device.signal_emitter())
            .await
            .expect("the change is sent");
    });
}

/// The line a shell logs for the battery the fake serves, at `percentage`.
fn reading(percentage: u32) -> String {
    format!("available=true reason= on_battery=true percentage={percentage} state=discharging time_left=3600")
}

/// How many lines the session logged that contain `text`.
fn count(session: &Gnoblin, text: &str) -> usize {
    session.log().iter().filter(|line| line.text.contains(text)).count()
}

/// The shell read the fake, was told a change, and, after `reload` (if any), was read again by a new generation that knew the battery
/// at once; then the fake left and the shell was told.
#[track_caller]
fn assert_the_battery_is_read_followed_and_lost(session: &mut Gnoblin, upower: Connection, reload: Option<&dyn Fn()>) {
    session.wait_log("the shell read the fake's battery", |line| {
        line.contains("battery ") && line.contains(&reading(50))
    });
    set_percentage(&upower, 40.0);
    session.wait_log("the shell was told the new charge", |line| {
        line.contains("battery changed:") && line.contains(&reading(40))
    });
    if let Some(reload) = reload {
        let reads = count(session, "battery read:");
        reload();
        session.wait_for("the new generation read the battery", |session| {
            count(session, "battery read:") > reads
        });
        let first = session
            .log()
            .into_iter()
            .filter(|line| line.text.contains("battery read:"))
            .nth(reads)
            .expect("the new generation's read");
        assert!(
            first.text.contains(&reading(40)),
            "a reload keeps the library's client, so the new generation reads the battery at once: {}",
            first.text
        );
        set_percentage(&upower, 30.0);
        session.wait_log("the new generation was told the next change", |line| {
            line.contains("battery changed:") && line.contains(&reading(30))
        });
    }
    drop(upower);
    session.wait_log("the shell was told UPower left", |line| {
        line.contains("battery changed:") && line.contains("available=false reason=not-running")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Example 40's Rust shell, built into the shells' target directory once per test binary.
fn rust_shell() -> &'static Path {
    static SHELL: LazyLock<Result<PathBuf, String>> = LazyLock::new(|| {
        let root = repo_root();
        let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native-shells");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = Command::new(cargo)
            .current_dir(&root)
            .args(["build", "--locked", "--manifest-path"])
            .arg(root.join("Cargo.toml"))
            .args(["-p", "gnoblin-example-services-battery"])
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .map_err(|error| format!("cannot run cargo: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "cargo build of example 40 failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(target.join("debug/libservices_battery.so"))
    });
    match &*SHELL {
        Ok(path) => path,
        Err(message) => panic!("{message}"),
    }
}

#[test]
fn example_40_a_rust_shell_reads_the_battery_is_told_a_change_and_hears_upower_leave() {
    let bus = Bus::start();
    let upower = fake_upower(&bus);
    let launch = Launch::compositor(&[])
        .with_arg(rust_shell())
        .with_env("LD_LIBRARY_PATH", &staged_library_path())
        .with_env("DBUS_SYSTEM_BUS_ADDRESS", bus.address());
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    assert_the_battery_is_read_followed_and_lost(&mut session, upower, None);
}

/// A script shell of example 40 in a copy of its directory, and a reload of it: a save of its file.
fn script_session(file: &str, bus: &Bus) -> (tempfile::TempDir, Gnoblin) {
    let dir = copy_example("40-services-battery");
    let mut session = start_script(
        Start::Compositor,
        &dir.path().join(file),
        &[("DBUS_SYSTEM_BUS_ADDRESS", bus.address())],
    );
    serving(&mut session);
    (dir, session)
}

fn touch(path: &Path, comment: &str) {
    let mut text = fs::read_to_string(path).expect("the shell's file");
    text.push_str(comment);
    fs::write(path, text).expect("the shell's file is saved");
}

#[test]
fn example_40_a_typescript_shell_reads_the_battery_keeps_it_across_a_reload_and_hears_upower_leave() {
    let bus = Bus::start();
    let upower = fake_upower(&bus);
    let (dir, mut session) = script_session("shell.ts", &bus);
    let file = dir.path().join("shell.ts");
    assert_the_battery_is_read_followed_and_lost(&mut session, upower, Some(&|| touch(&file, "\n// saved again\n")));
}

#[test]
fn example_40_a_python_shell_reads_the_battery_keeps_it_across_a_reload_and_hears_upower_leave() {
    let bus = Bus::start();
    let upower = fake_upower(&bus);
    let (dir, mut session) = script_session("shell.py", &bus);
    let file = dir.path().join("shell.py");
    assert_the_battery_is_read_followed_and_lost(&mut session, upower, Some(&|| touch(&file, "\n# saved again\n")));
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
}
