//! Example 40 run for real from the three languages: the shipped binary serving a shell that reads the battery from the services
//! library, with a fake UPower on a private bus that stands for the system bus (`DBUS_SYSTEM_BUS_ADDRESS`).
//!
//! What is asserted is what each shell logs: the battery as the fake serves it, a change of the charge told as `changed` with the new
//! value, and `available` going false with `not-running` when the fake leaves the bus. The script shells are also reloaded: the new
//! generation reads the battery at once, as the library's client still has it (no `starting`, so no new connection), and is told the
//! next change.

use futures_lite::future::block_on;
use gnoblin_service_testkit::Bus;
use zbus::Connection;
use zbus::connection::Builder;

use crate::support::native_shell::{Gnoblin, Home, Launch, services_shells, staged_library_path};
use crate::{first_after, save_again, services_script};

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
        let first = first_after(session, "battery read:", reload);
        assert!(
            first.contains(&reading(40)),
            "a reload keeps the library's client, so the new generation reads the battery at once: {first}"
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

#[test]
fn example_40_a_rust_shell_reads_the_battery_is_told_a_change_and_hears_upower_leave() {
    let bus = Bus::start();
    let upower = fake_upower(&bus);
    let launch = Launch::compositor(&[])
        .with_arg(services_shells().battery.clone())
        .with_env("LD_LIBRARY_PATH", &staged_library_path())
        .with_env("DBUS_SYSTEM_BUS_ADDRESS", bus.address());
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    assert_the_battery_is_read_followed_and_lost(&mut session, upower, None);
}

#[test]
fn example_40_a_typescript_shell_reads_the_battery_keeps_it_across_a_reload_and_hears_upower_leave() {
    let bus = Bus::start();
    let upower = fake_upower(&bus);
    let (dir, mut session) = services_script(
        "40-services-battery",
        "shell.ts",
        &[("DBUS_SYSTEM_BUS_ADDRESS", bus.address())],
    );
    let file = dir.path().join("shell.ts");
    assert_the_battery_is_read_followed_and_lost(&mut session, upower, Some(&|| save_again(&file)));
}

#[test]
fn example_40_a_python_shell_reads_the_battery_keeps_it_across_a_reload_and_hears_upower_leave() {
    let bus = Bus::start();
    let upower = fake_upower(&bus);
    let (dir, mut session) = services_script(
        "40-services-battery",
        "shell.py",
        &[("DBUS_SYSTEM_BUS_ADDRESS", bus.address())],
    );
    let file = dir.path().join("shell.py");
    assert_the_battery_is_read_followed_and_lost(&mut session, upower, Some(&|| save_again(&file)));
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
}
