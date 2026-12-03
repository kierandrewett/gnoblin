//! The IPC thread never waits for the portal's state lock: a handler holds it across a consent offer, only the IPC thread
//! can send the offer, and a graph event the thread has read must wait for the lock to be free.
//!
//! The compositor is a scripted transport. The test plays the handler: it takes the portal's lock, lets the thread
//! read two graph events and a dialog's answer, then makes the offer while still holding the lock. A thread that
//! waited for the lock would never serve the offer, so every wait here is under a deadline. Once the handler lets go
//! the queued work must be applied, in the order it was read.
//!
//! The same scripted compositor answers the subscription with the snapshot a session has when the portal connects:
//! the settings it holds are published from it, and no other object's events touch them.

mod support;

use std::collections::VecDeque;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_client::wire::{self, member};
use gnoblin_client::{Client, Transport as ClientTransport};
use gnoblin_model::{Fields, ObjectId, ObjectView, Observation, Revision, Snapshot, TypeKey, Value};
use gnoblin_proto::{CodecError, Envelope, Handshake, Transport, Version};
use support::bus::Bus;
use xdg_desktop_portal_gnoblin::consent::{ConsentOutcome, Interface, NewSession, Pending, PortalCapability};
use xdg_desktop_portal_gnoblin::{Backends, IpcHost, Portal, Setting};
use zbus::connection::Builder;

const DEADLINE: Duration = Duration::from_secs(10);
const BUS: &str = ":1.42";
const APP: &str = "org.example.Capture";
const SESSION: &str = "/org/freedesktop/portal/desktop/session/1";

/// What the scripted compositor has been sent and has handed out.
#[derive(Default)]
struct Script {
    inbound: VecDeque<Envelope>,
    sent: Vec<Envelope>,
    /// How many frames the thread has read.
    read: usize,
    /// What the subscription starts from; `None` refuses the subscription.
    snapshot: Option<Snapshot>,
}

/// The compositor, as the portal's IPC thread sees it: the test pushes frames, the thread reads them.
#[derive(Clone, Default)]
struct Compositor(Arc<Mutex<Script>>);

impl Compositor {
    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, envelope: Envelope) {
        self.script().inbound.push_back(envelope);
    }

    fn wait_until(&self, what: &str, ready: impl Fn(&Script) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !ready(&self.script()) {
            assert!(Instant::now() < deadline, "the scripted compositor never saw {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Transport for Compositor {
    fn send(&mut self, envelope: &Envelope, _fds: &[BorrowedFd<'_>]) -> Result<(), CodecError> {
        let mut script = self.script();
        // The loop subscribes first. With no snapshot scripted the compositor refuses it, which the loop logs and
        // carries on from.
        if envelope.member == member::SUBSCRIBE {
            let answer = match &script.snapshot {
                Some(snapshot) => Envelope::reply(
                    wire::NAMESPACE,
                    member::SUBSCRIBE,
                    envelope.request_id,
                    wire::snapshot_payload(snapshot),
                ),
                None => Envelope::error(
                    wire::NAMESPACE,
                    member::SUBSCRIBE,
                    envelope.request_id,
                    "unknown-slot",
                    "no settings object in this script",
                ),
            };
            script.inbound.push_back(answer);
        }
        script.sent.push(envelope.clone());
        Ok(())
    }

    fn receive(&mut self, _fds: &mut Vec<OwnedFd>) -> Result<Option<Envelope>, CodecError> {
        {
            let mut script = self.script();
            if let Some(envelope) = script.inbound.pop_front() {
                script.read += 1;
                return Ok(Some(envelope));
            }
        }
        std::thread::sleep(Duration::from_millis(5));
        Err(CodecError::Io(std::io::Error::from(std::io::ErrorKind::TimedOut)))
    }
}

impl ClientTransport for Compositor {
    fn send_handshake(&mut self, _frame: &Handshake) -> Result<(), gnoblin_client::HandshakeError> {
        Ok(())
    }

    fn receive_handshake(&mut self) -> Result<Handshake, gnoblin_client::HandshakeError> {
        Ok(Handshake::accept(version()))
    }

    fn set_read_timeout(&mut self, _timeout: Option<Duration>) -> Result<(), gnoblin_client::ClientError> {
        Ok(())
    }
}

fn version() -> Version {
    Version::new(0, 2, 0)
}

/// The settings object with its `icon_theme` at `theme`.
fn icon_theme(theme: &str) -> Envelope {
    wire::observation(&Observation::Opened {
        view: ObjectView::new(
            ObjectId::new(1),
            TypeKey::new("gnoblin", "settings"),
            std::iter::once(("icon_theme".to_owned(), Value::Text(theme.to_owned()))).collect(),
        ),
        revision: Revision::ZERO,
    })
}

#[test]
fn a_graph_event_read_while_a_handler_holds_the_lock_waits_and_is_applied_in_order_after_it_lets_go() {
    let bus = Bus::start();
    let compositor = Compositor::default();
    let client = Client::connect(compositor.clone(), version()).expect("the scripted compositor accepts");
    let (host, ipc_loop) = IpcHost::pair(client);
    let connection = futures_lite::future::block_on(Builder::address(bus.address()).build()).expect("the private bus");
    let portal = Portal::new(connection, Box::new(host), Backends::default(), 60_000, true);
    {
        let mut shared = portal.lock();
        shared
            .guard
            .create(NewSession {
                bus_name: BUS.to_owned(),
                app_id: APP.to_owned(),
                sandboxed: Some(true),
                interface: Interface::ScreenCast,
                path: SESSION.to_owned(),
            })
            .expect("a session");
        shared.guard.start(BUS, SESSION).expect("it starts");
    }
    let looped = portal.clone();
    std::thread::spawn(move || ipc_loop.run(looped));

    // The handler: it takes the lock, waits for the thread to have read the work, then offers a prompt with the lock held.
    let (locked_tx, locked_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel();
    let handler_portal = portal.clone();
    std::thread::spawn(move || {
        let mut shared = handler_portal.lock();
        locked_tx.send(()).expect("the test is listening");
        go_rx.recv().expect("the test says go");
        let now = shared.now();
        let asked = shared.guard.ask(now, BUS, SESSION, PortalCapability::Capture, "");
        // Still holding the lock: nothing the thread read has been applied.
        let applied_while_held = shared
            .settings
            .read("org.gnome.desktop.interface", "icon-theme")
            .cloned();
        drop(shared);
        let _ = done_tx.send((asked, applied_while_held));
    });
    locked_rx.recv_timeout(DEADLINE).expect("the handler took the lock");

    // The thread reads two graph events while the handler holds the lock, then the handler offers.
    compositor.push(icon_theme("first"));
    compositor.push(icon_theme("second"));
    compositor.wait_until("both events read", |script| script.read >= 3);
    std::thread::sleep(Duration::from_millis(100));
    go_tx.send(()).expect("the handler waits");

    // A thread that waits for the lock never serves this offer.
    let (asked, applied_while_held) = done_rx
        .recv_timeout(DEADLINE)
        .expect("the IPC thread served the offer while the handler held the lock: it did not deadlock");
    assert!(
        applied_while_held.is_none(),
        "an event is not applied under the handler's lock"
    );
    let pending = asked.unwrap_or_else(|refusal| panic!("the offer stands: {refusal:?}"));
    assert!(matches!(pending, Pending::Asked { .. }), "a prompt was offered");

    // The dialog is answered, and the answer queues behind the two events.
    let ticket = {
        compositor.wait_until("the offer", |script| {
            script.sent.iter().any(|e| e.member == member::PORTAL_UI)
        });
        compositor
            .script()
            .sent
            .iter()
            .find(|e| e.member == member::PORTAL_UI)
            .expect("the offer was sent")
            .request_id
    };
    compositor.push(wire::portal_outcome(ticket, "handled", ""));

    let outcome = futures_lite::future::block_on(futures_lite::future::or(
        async { Some(xdg_desktop_portal_gnoblin::iface::wait(pending).await) },
        async {
            async_io::Timer::after(DEADLINE).await;
            None
        },
    ));
    assert_eq!(
        outcome,
        Some(ConsentOutcome::Granted),
        "the deferred answer was applied once the handler let go"
    );

    // Both events were applied, in the order they were read: the last one stands.
    let deadline = Instant::now() + DEADLINE;
    loop {
        let value = portal
            .lock()
            .settings
            .read("org.gnome.desktop.interface", "icon-theme")
            .cloned();
        if value == Some(Setting::Text("second".to_owned())) {
            break;
        }
        assert!(Instant::now() < deadline, "the settings never held `second`: {value:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Wait until `ready` holds of the portal's settings, or fail naming `what`.
fn wait_for_settings(portal: &Portal, what: &str, ready: impl Fn(&xdg_desktop_portal_gnoblin::Table) -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !ready(&portal.lock().settings) {
        assert!(Instant::now() < deadline, "the portal never published {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The compositor creates its settings object before the portal connects, so the values a session starts with reach
/// the portal only in the snapshot its subscription starts from: they are published from it at once, not at the first
/// change (gnoblin-prlg: the accent reached apps only after the first save of `config.kdl`). The settings are one
/// object's, so another object opening, changing a property with a settings name, or closing leaves them as they are.
#[test]
fn the_settings_held_when_the_portal_subscribes_are_published_and_only_their_object_changes_them() {
    const APPEARANCE: &str = "org.freedesktop.appearance";
    const TEAL: (f64, f64, f64) = (0.125, 0.5, 0.625);
    let bus = Bus::start();
    let compositor = Compositor::default();
    let settings = Fields::from([
        ("color_scheme".to_owned(), Value::Uint(1)),
        ("accent_red".to_owned(), Value::Double(TEAL.0)),
        ("accent_green".to_owned(), Value::Double(TEAL.1)),
        ("accent_blue".to_owned(), Value::Double(TEAL.2)),
        ("icon_theme".to_owned(), Value::Text("Adwaita".to_owned())),
    ]);
    compositor.script().snapshot = Some(Snapshot::new(
        Revision::new(7),
        vec![
            ObjectView::new(ObjectId::new(2), TypeKey::new("gnoblin", "settings"), settings),
            ObjectView::new(ObjectId::new(1), TypeKey::new("gnoblin", "session"), Fields::new()),
        ],
    ));
    let client = Client::connect(compositor.clone(), version()).expect("the scripted compositor accepts");
    let (host, ipc_loop) = IpcHost::pair(client);
    let connection = futures_lite::future::block_on(Builder::address(bus.address()).build()).expect("the private bus");
    let portal = Portal::new(connection, Box::new(host), Backends::default(), 60_000, true);
    let looped = portal.clone();
    std::thread::spawn(move || ipc_loop.run(looped));

    let teal = Setting::Color(TEAL.0, TEAL.1, TEAL.2);
    wait_for_settings(&portal, "the accent the session started with", |table| {
        table.read(APPEARANCE, "accent-color") == Some(&teal)
    });
    assert_eq!(
        portal.lock().settings.read(APPEARANCE, "color-scheme"),
        Some(&Setting::Uint(1)),
        "the colour scheme the session started with is published too"
    );

    // Another object opens, changes a property that has a settings name, and closes.
    compositor.push(wire::observation(&Observation::Opened {
        view: ObjectView::new(ObjectId::new(3), TypeKey::new("gnoblin", "notification"), Fields::new()),
        revision: Revision::new(8),
    }));
    compositor.push(wire::observation(&Observation::Changed {
        object: ObjectId::new(3),
        property: "color_scheme".to_owned(),
        value: Value::Uint(2),
        revision: Revision::new(9),
    }));
    compositor.push(wire::observation(&Observation::Closed {
        object: ObjectId::new(3),
        revision: Revision::new(10),
    }));
    // Then the settings object changes, so the test knows the three before it were applied.
    compositor.push(wire::observation(&Observation::Changed {
        object: ObjectId::new(2),
        property: "icon_theme".to_owned(),
        value: Value::Text("after".to_owned()),
        revision: Revision::new(11),
    }));
    wait_for_settings(&portal, "the settings object's own change", |table| {
        table.read("org.gnome.desktop.interface", "icon-theme") == Some(&Setting::Text("after".to_owned()))
    });
    let shared = portal.lock();
    assert_eq!(
        shared.settings.read(APPEARANCE, "accent-color"),
        Some(&teal),
        "another object's events leave the accent"
    );
    assert_eq!(
        shared.settings.read(APPEARANCE, "color-scheme"),
        Some(&Setting::Uint(1)),
        "another object's property is not the colour scheme"
    );
}
