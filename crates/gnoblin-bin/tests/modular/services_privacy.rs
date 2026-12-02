//! Example 41's privacy indicator run for real from the three languages: the shipped binary serving a shell that reads the services
//! library's `privacy`, with a fake `org.gnoblin.Privacy` on a private session bus (`DBUS_SESSION_BUS_ADDRESS`) in place of the services
//! role's agent.
//!
//! What is asserted is what each shell logs: the activity the fake serves, a microphone that starts recording told as `changed`, and
//! `available` going false with `not-running` when the fake leaves the bus. The script shells are also reloaded: the new generation
//! reads the activity at once, as the library's client still has it.

use futures_lite::future::block_on;
use gnoblin_service_testkit::Bus;
use zbus::Connection;
use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;

use crate::support::native_shell::{Gnoblin, Home, Launch, services_shells, staged_library_path};
use crate::{first_after, save_again, services_script};

const PATH: &str = "/org/gnoblin/Privacy";

/// The session's privacy agent as the services role serves it, with the activity the test sets.
struct FakeAgent {
    microphone: bool,
}

#[zbus::interface(name = "org.gnoblin.Privacy")]
impl FakeAgent {
    async fn get_activity(&self) -> (bool, bool, bool) {
        (true, self.microphone, false)
    }

    #[zbus(signal)]
    async fn activity_changed(
        emitter: &SignalEmitter<'_>,
        available: bool,
        microphone_in_use: bool,
        camera_in_use: bool,
    ) -> zbus::Result<()>;
}

/// A fake agent on `bus`: it has read PipeWire, and nothing records.
fn fake_agent(bus: &Bus) -> Connection {
    block_on(
        Builder::address(bus.address())
            .name("org.gnoblin.Privacy")
            .serve_at(PATH, FakeAgent { microphone: false })
            .build(),
    )
    .expect("the fake agent serves")
}

/// The fake's microphone starts recording, and it says so (`ActivityChanged`).
fn start_recording(agent: &Connection) {
    block_on(async {
        let iface = agent
            .object_server()
            .interface::<_, FakeAgent>(PATH)
            .await
            .expect("the fake's interface");
        iface.get_mut().await.microphone = true;
        FakeAgent::activity_changed(iface.signal_emitter(), true, true, false)
            .await
            .expect("the change is sent");
    });
}

/// The line a shell logs for the activity the fake serves.
fn reading(microphone: bool) -> String {
    format!("available=true reason= microphone={microphone} camera=false")
}

/// The shell read the fake, was told the microphone started, and, after `reload` (if any), was read again by a new generation that knew
/// it at once; then the fake left and the shell was told.
#[track_caller]
fn assert_the_indicator_follows_the_agent(session: &mut Gnoblin, agent: Connection, reload: Option<&dyn Fn()>) {
    session.wait_log("the shell read the fake's activity", |line| {
        line.contains("privacy ") && line.contains(&reading(false))
    });
    start_recording(&agent);
    session.wait_log("the shell was told the microphone records", |line| {
        line.contains("privacy changed:") && line.contains(&reading(true))
    });
    if let Some(reload) = reload {
        let first = first_after(session, "privacy read:", reload);
        assert!(
            first.contains(&reading(true)),
            "a reload keeps the library's client, so the new generation reads the activity at once: {first}"
        );
    }
    drop(agent);
    session.wait_log("the shell was told the agent left", |line| {
        line.contains("privacy changed:") && line.contains("available=false reason=not-running")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_41_a_rust_shell_shows_the_microphone_and_hears_the_agent_leave() {
    let bus = Bus::start();
    let agent = fake_agent(&bus);
    let launch = Launch::compositor(&[])
        .with_arg(services_shells().audio.clone())
        .with_env("LD_LIBRARY_PATH", &staged_library_path())
        .with_env("DBUS_SESSION_BUS_ADDRESS", bus.address());
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    assert_the_indicator_follows_the_agent(&mut session, agent, None);
}

/// A script shell of example 41 with the fake agent, and a reload of it.
fn script(file: &str) {
    let bus = Bus::start();
    let agent = fake_agent(&bus);
    let (dir, mut session) = services_script(
        "41-services-audio",
        file,
        &[("DBUS_SESSION_BUS_ADDRESS", bus.address())],
    );
    let path = dir.path().join(file);
    assert_the_indicator_follows_the_agent(&mut session, agent, Some(&|| save_again(&path)));
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
}

#[test]
fn example_41_a_typescript_shell_shows_the_microphone_across_a_reload_and_hears_the_agent_leave() {
    script("shell.ts");
}

#[test]
fn example_41_a_python_shell_shows_the_microphone_across_a_reload_and_hears_the_agent_leave() {
    script("shell.py");
}
