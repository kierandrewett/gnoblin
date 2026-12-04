//! Example 41's privacy indicator run for real: the shipped binary serving a plugin that reads the services library's `privacy`, with a
//! fake `org.gnoblin.Privacy` on a private session bus (`DBUS_SESSION_BUS_ADDRESS`) in place of the services role's agent.
//!
//! What is asserted is what the plugin logs: the activity the fake serves, a microphone that starts recording told as `changed`, and
//! `available` going false with `not-running` when the fake leaves the bus.

use futures_lite::future::block_on;
use gnoblin_service_testkit::Bus;
use zbus::Connection;
use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;

use crate::support::native_plugin::{Gnoblin, Home, Launch, services_plugins, staged_library_path};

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

/// The line a plugin logs for the activity the fake serves.
fn reading(microphone: bool) -> String {
    format!("available=true reason= microphone={microphone} camera=false")
}

/// The plugin read the fake and was told the microphone started; then the fake left and the plugin was told.
#[track_caller]
fn assert_the_indicator_follows_the_agent(session: &mut Gnoblin, agent: Connection) {
    session.wait_log("the plugin read the fake's activity", |line| {
        line.contains("privacy ") && line.contains(&reading(false))
    });
    start_recording(&agent);
    session.wait_log("the plugin was told the microphone records", |line| {
        line.contains("privacy changed:") && line.contains(&reading(true))
    });
    drop(agent);
    session.wait_log("the plugin was told the agent left", |line| {
        line.contains("privacy changed:") && line.contains("available=false reason=not-running")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_41_a_rust_plugin_shows_the_microphone_and_hears_the_agent_leave() {
    let bus = Bus::start();
    let agent = fake_agent(&bus);
    let launch = Launch::compositor(&[])
        .with_plugin(services_plugins().audio.clone())
        .with_env("LD_LIBRARY_PATH", &staged_library_path())
        .with_env("DBUS_SESSION_BUS_ADDRESS", bus.address());
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    assert_the_indicator_follows_the_agent(&mut session, agent);
}
