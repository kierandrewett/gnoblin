//! The verbs and signals of the compositor's `gnoblin` namespace, called from a native plugin in a real session.
//!
//! The session is the shipped binary on a headless backend with the fixture plugin `plugin-verbs` loaded in its process. The plugin
//! calls `idle.inhibit` and gets the compositor's answer, is refused for a verb on an object that does not exist, is refused before
//! anything goes out for a wrong argument list, and subscribes to the session's `bell`. What each assertion reads is what the
//! compositor holds (the `idle` object's hold count, read through a fresh owner connection) and what the plugin printed, so the call
//! really crossed the owner socket and the signal really came back over it.

use std::path::Path;

use gnoblin_client::Client;
use gnoblin_client::unix::UnixTransport;
use gnoblin_model::{Filter, TypeKey, Value};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::system_bell::v1::client::xdg_system_bell_v1::XdgSystemBellV1;

mod support;
use support::native_plugin::*;

/// How many holds keep the session awake, as the compositor's `idle` object publishes it: read through a fresh owner connection.
fn inhibitors(ipc: &Path) -> u64 {
    let transport = UnixTransport::connect(ipc).expect("the session is listening");
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    let mut client =
        Client::connect(transport, gnoblin_types::Version::new(major, minor, patch)).expect("the handshake");
    let snapshot = client.subscribe(Filter::All).expect("the snapshot");
    let view = snapshot
        .objects()
        .iter()
        .find(|view| view.ty() == &TypeKey::gnoblin("idle"))
        .expect("the compositor publishes an idle object");
    match view.property("inhibitors") {
        Some(Value::Uint(count)) => *count,
        other => panic!("the idle object's inhibitors is {other:?}"),
    }
}

struct Ringing;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Ringing {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(Ringing: ignore XdgSystemBellV1);

/// A Wayland client that rings the system bell (`xdg_system_bell_v1`): what an application does when it wants the user's attention.
struct Ringer {
    _connection: Connection,
    queue: EventQueue<Ringing>,
    bell: XdgSystemBellV1,
}

impl Ringer {
    fn connect(socket: &Path) -> Self {
        let stream = std::os::unix::net::UnixStream::connect(socket).expect("the session is listening");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<Ringing>(&connection).expect("the global list");
        let bell: XdgSystemBellV1 = globals
            .bind(&queue.handle(), 1..=1, ())
            .expect("the session advertises xdg_system_bell_v1");
        Self {
            _connection: connection,
            queue,
            bell,
        }
    }

    fn ring(&mut self) {
        self.bell.ring(None);
        self.queue.roundtrip(&mut Ringing).expect("the ring is delivered");
    }
}

#[test]
fn a_native_plugin_calls_a_verb_and_hears_the_answer_and_a_signal_over_the_owner_socket() {
    let mut session = Gnoblin::start(Start::Compositor, &plugins().verbs, &[], &[]);
    session.wait_serving();
    session.wait_log("the plugin is ready", |line| line.contains("[plugin-verbs] ready"));

    // The verb crossed the owner socket: the compositor holds the session awake under the plugin's holder name, and the plugin was
    // told it was done (a bare `done` has no value).
    session.wait_log("the inhibit is answered", |line| {
        line.contains("[plugin-verbs] inhibit answered ok result=\"\"")
    });
    let ipc = session.ipc();
    session.wait_for("the compositor counts the plugin's hold", |_| inhibitors(&ipc) == 1);

    // A verb on an object the compositor does not have is refused with the compositor's code, never a hang; a wrong argument list
    // never leaves the plugin.
    session.wait_log("the missing object is refused", |line| {
        line.contains("[plugin-verbs] logout on a missing object answered refused code=")
    });
    session.wait_log("the wrong arguments are refused before they are sent", |line| {
        line.contains("[plugin-verbs] inhibit with no holder refused:")
    });
    assert_eq!(
        inhibitors(&ipc),
        1,
        "the refused calls made no hold: {}",
        session.log_text()
    );

    // The signal: an application rings the bell, the compositor counts it, and the plugin hears it with the count as its payload.
    let mut ringer = Ringer::connect(&session.wayland());
    ringer.ring();
    session.wait_log("the plugin hears the first bell", |line| {
        line.contains("[plugin-verbs] bell count=1 ")
    });
    ringer.ring();
    session.wait_log("and the second, with the count the compositor kept", |line| {
        line.contains("[plugin-verbs] bell count=2 ")
    });
    assert!(
        session.log().iter().all(|line| !line.text.contains("wrong shape")),
        "{}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}
