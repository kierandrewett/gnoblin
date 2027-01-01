//! The logind integration over a private bus. A fake `org.freedesktop.login1` serves the manager (`GetSessionByPID`,
//! `Inhibit`, `InhibitDelayMaxUSec`) and emits the signals logind sends (`PrepareForSleep`, and a session's `Lock` and
//! `Unlock`). The compositor seam records each relay, and whether the sleep inhibitor was still held when it was made. The
//! test stands in for the compositor's answer: it finishes the relayed sleep's operation through
//! [`ScreenSaver::observe_model`], as the services role does when the completion arrives.
//!
//! The inhibitor is a file descriptor logind hands out. The fake keeps the peer end of each socket it returns, so "the
//! service still holds the inhibitor" is "the peer has not seen end of file". The service closing its copy is what releases
//! the sleep delay.
//!
//! Every test starts its own `dbus-daemon` through `gnoblin-service-testkit`, so none of them can reach the developer's
//! system or session bus.

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_lite::future::block_on;
use gnoblin_client::SessionLock;
use gnoblin_model::{ObjectId, Observation, OperationId, OperationOutcome, Revision};
use gnoblin_service_screensaver::logind;
use gnoblin_service_screensaver::{Compositor, ScreenSaver};
use gnoblin_service_testkit::Bus;
use zbus::Connection;
use zbus::connection::Builder;
use zbus::fdo;
use zbus::{OwnedFd, OwnedObjectPath};

/// How long a test waits for the service to act on a bus event.
const TIMEOUT: Duration = Duration::from_secs(10);

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
/// The session the fake reports for every process, so the service's own session is this one.
const OWN_SESSION: &str = "/org/freedesktop/login1/session/_31";
/// Another session on the same seat, whose requests must not be relayed.
const OTHER_SESSION: &str = "/org/freedesktop/login1/session/_32";
/// The fake's `InhibitDelayMaxSec`: short, so a test that waits it out stays quick.
const DELAY: Duration = Duration::from_secs(2);

/// One relay the service made to the compositor.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Relay {
    /// `relay_sleep(starting)`, and whether the newest inhibitor was still held when it was made.
    Sleep { starting: bool, held: bool },
    /// `relay_lock(locking)`.
    Lock(bool),
}

/// The state the fake logind and the compositor recorder share.
#[derive(Clone, Default)]
struct World {
    /// The peer end of every inhibitor the fake handed out, oldest first.
    peers: Arc<Mutex<Vec<UnixStream>>>,
    /// Every relay, in order.
    relays: Arc<Mutex<Vec<Relay>>>,
    /// The operation each `relay_sleep` returned, in order.
    operations: Arc<Mutex<Vec<OperationId>>>,
    next_operation: Arc<AtomicU64>,
    /// Locks the service asked for itself: there must be none.
    locks: Arc<AtomicU64>,
    /// Makes the compositor refuse `relay_sleep`.
    refuse_sleep: Arc<AtomicBool>,
    /// How many of the next `Inhibit` calls the fake refuses.
    refuse_inhibits: Arc<AtomicU64>,
}

impl World {
    /// Whether the newest inhibitor is still held by the service. A peer that reads end of file has lost its last write
    /// end, so the service has released it.
    fn newest_inhibitor_held(&self) -> bool {
        self.peers.lock().unwrap().last().is_some_and(is_held)
    }

    fn inhibitor_count(&self) -> usize {
        self.peers.lock().unwrap().len()
    }

    /// How many inhibitors the service holds now.
    fn held_count(&self) -> usize {
        self.peers.lock().unwrap().iter().filter(|peer| is_held(peer)).count()
    }

    fn relays(&self) -> Vec<Relay> {
        self.relays.lock().unwrap().clone()
    }

    /// The operation the newest `relay_sleep` returned.
    fn newest_operation(&self) -> OperationId {
        *self.operations.lock().unwrap().last().expect("a sleep was relayed")
    }
}

/// Whether the service still holds the other end of `peer`. The read is non-blocking, and nothing is ever written to the
/// socket, so a held inhibitor reports `WouldBlock`.
fn is_held(peer: &UnixStream) -> bool {
    peer.set_nonblocking(true).expect("the peer socket accepts a flag");
    let mut byte = [0u8; 1];
    let held = match (&*peer).read(&mut byte) {
        Ok(0) => false,
        Ok(_) => true,
        Err(error) => error.kind() == ErrorKind::WouldBlock,
    };
    peer.set_nonblocking(false).expect("the peer socket accepts a flag");
    held
}

impl Compositor for World {
    fn idle_ms(&self) -> Result<u64, String> {
        Ok(0)
    }

    fn lock_state(&self) -> Result<Option<SessionLock>, String> {
        Ok(Some(SessionLock::NotLocked))
    }

    fn lock(&self) -> Result<(), String> {
        self.locks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn inhibit(&self, _holder: &str) -> Result<(), String> {
        Ok(())
    }

    fn uninhibit(&self, _holder: &str) -> Result<(), String> {
        Ok(())
    }

    fn relay_sleep(&self, starting: bool) -> Result<OperationId, String> {
        let held = self.newest_inhibitor_held();
        self.relays.lock().unwrap().push(Relay::Sleep { starting, held });
        if self.refuse_sleep.load(Ordering::SeqCst) {
            return Err("the compositor refused the relay".to_owned());
        }
        let operation = OperationId::new(self.next_operation.fetch_add(1, Ordering::SeqCst) + 1);
        self.operations.lock().unwrap().push(operation);
        Ok(operation)
    }

    fn relay_lock(&self, locking: bool) -> Result<(), String> {
        self.relays.lock().unwrap().push(Relay::Lock(locking));
        Ok(())
    }
}

/// The fake manager: the members the service uses, with logind's own argument checks.
struct Manager {
    world: World,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    /// Every process is in `OWN_SESSION`, so the service's session is the one it follows.
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, _pid: u32) -> fdo::Result<OwnedObjectPath> {
        OwnedObjectPath::try_from(OWN_SESSION.to_owned()).map_err(|error| fdo::Error::Failed(error.to_string()))
    }

    /// Hands out one end of a socket pair. Only a delay inhibitor for sleep is a real inhibitor, so anything else is
    /// refused the way logind refuses it.
    fn inhibit(&self, what: String, _who: String, _why: String, mode: String) -> fdo::Result<OwnedFd> {
        if what != "sleep" || mode != "delay" {
            return Err(fdo::Error::InvalidArgs(format!("unsupported inhibit {what} {mode}")));
        }
        let refusing = self.world.refuse_inhibits.load(Ordering::SeqCst);
        if refusing > 0 {
            self.world.refuse_inhibits.store(refusing - 1, Ordering::SeqCst);
            return Err(fdo::Error::Failed("the inhibitor table is full".to_owned()));
        }
        let (peer, end) = UnixStream::pair().map_err(|error| fdo::Error::Failed(error.to_string()))?;
        self.world.peers.lock().unwrap().push(peer);
        Ok(OwnedFd::from(std::os::fd::OwnedFd::from(end)))
    }

    /// The longest delay an inhibitor may hold a sleep, in microseconds.
    #[zbus(property, name = "InhibitDelayMaxUSec")]
    fn inhibit_delay_max_usec(&self) -> u64 {
        u64::try_from(DELAY.as_micros()).expect("the delay fits")
    }
}

/// Serve the fake logind on `address` as `org.freedesktop.login1`. The returned connection is the one the fake emits its
/// signals from; dropping it is logind leaving the bus.
fn fake_logind(address: &str, world: World) -> Connection {
    // The connection serves the manager from the first message it reads, and the name is requested after that: a call that reaches
    // the name always finds the manager.
    let server = block_on(
        Builder::address(address)
            .serve_at(MANAGER_PATH, Manager { world })
            .build(),
    )
    .expect("the fake connects and serves the manager");
    block_on(server.request_name(LOGIND)).expect("the fake owns the logind name");
    server
}

/// Start the service's logind watch, connecting to the private bus as the service connects to the system bus.
fn watch(address: &str, service: &ScreenSaver) {
    let address = address.to_owned();
    logind::watch(service, move || block_on(Builder::address(address.as_str()).build()))
        .expect("the logind watch starts");
}

/// Emit `PrepareForSleep` from the manager, as logind does before the machine suspends (`true`) and after it resumes
/// (`false`).
fn prepare_for_sleep(logind: &Connection, going_down: bool) {
    block_on(logind.emit_signal(None::<&str>, MANAGER_PATH, MANAGER, "PrepareForSleep", &going_down))
        .expect("the signal is emitted");
}

/// Emit a session's `Lock` or `Unlock` on `path`, as logind does for `loginctl lock-session` and `unlock-session`.
fn session_signal(logind: &Connection, path: &str, member: &str) {
    block_on(logind.emit_signal(None::<&str>, path, SESSION, member, &())).expect("the signal is emitted");
}

/// The compositor says the session may sleep: the relayed sleep's operation finished.
fn finish(service: &ScreenSaver, operation: OperationId) {
    service.observe_model(&Observation::Finished {
        operation,
        object: ObjectId::new(1),
        outcome: OperationOutcome::Done,
        revision: Revision::new(1),
    });
}

/// Poll `condition` until it holds, failing the test at the deadline.
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The world, the service answering from it, and the fake logind, with the service's watch started.
fn started(bus: &Bus) -> (World, ScreenSaver, Connection) {
    let world = World::default();
    let logind = fake_logind(bus.address(), world.clone());
    let service = ScreenSaver::new(Box::new(world.clone()));
    watch(bus.address(), &service);
    wait_until("the service takes its sleep inhibitor", || {
        world.inhibitor_count() == 1 && world.newest_inhibitor_held()
    });
    (world, service, logind)
}

#[test]
fn a_sleep_is_relayed_and_held_until_the_session_may_sleep() {
    let bus = Bus::start();
    let (world, service, logind) = started(&bus);

    prepare_for_sleep(&logind, true);

    wait_until("the sleep is relayed", || !world.relays().is_empty());
    assert_eq!(
        world.relays(),
        [Relay::Sleep {
            starting: true,
            held: true
        }],
        "the sleep must be relayed while the inhibitor is held"
    );
    // How long it stands with no answer is `an_unanswered_sleep_releases_the_inhibitor_before_loginds_delay_runs_out`.
    assert!(
        world.newest_inhibitor_held(),
        "the inhibitor was released before the session was ready"
    );

    finish(&service, world.newest_operation());

    wait_until("the inhibitor is released once the session may sleep", || {
        !world.newest_inhibitor_held()
    });
    assert_eq!(
        world.locks.load(Ordering::SeqCst),
        0,
        "the service must lock nothing itself"
    );
}

#[test]
fn an_unanswered_sleep_releases_the_inhibitor_before_loginds_delay_runs_out() {
    let bus = Bus::start();
    let (world, _service, logind) = started(&bus);

    let announced = Instant::now();
    prepare_for_sleep(&logind, true);
    wait_until("the sleep is relayed", || !world.relays().is_empty());

    wait_until("the inhibitor is released at logind's delay", || {
        !world.newest_inhibitor_held()
    });
    let held_for = announced.elapsed();
    assert!(
        held_for >= DELAY - logind::MARGIN - Duration::from_millis(50),
        "released after {held_for:?}, before logind's delay was nearly out"
    );
    assert!(held_for < DELAY, "released after {held_for:?}, past logind's delay");
}

#[test]
fn a_refused_relay_releases_the_inhibitor_at_once() {
    let bus = Bus::start();
    let (world, _service, logind) = started(&bus);
    world.refuse_sleep.store(true, Ordering::SeqCst);

    let announced = Instant::now();
    prepare_for_sleep(&logind, true);

    wait_until("the inhibitor is released", || !world.newest_inhibitor_held());
    assert!(
        announced.elapsed() < DELAY / 2,
        "a refused relay held the sleep for {:?}",
        announced.elapsed()
    );
    assert_eq!(
        world.relays(),
        [Relay::Sleep {
            starting: true,
            held: true
        }]
    );
}

#[test]
fn a_resume_takes_the_inhibitor_again_once_and_relays_it() {
    let bus = Bus::start();
    let (world, service, logind) = started(&bus);

    prepare_for_sleep(&logind, true);
    wait_until("the sleep is relayed", || !world.relays().is_empty());
    finish(&service, world.newest_operation());
    wait_until("the inhibitor is released", || !world.newest_inhibitor_held());

    prepare_for_sleep(&logind, false);
    wait_until("the resume is relayed", || world.relays().len() == 2);
    assert_eq!(
        world.relays()[1],
        Relay::Sleep {
            starting: false,
            held: true
        },
        "the inhibitor must be taken again before the resume is relayed"
    );
    assert_eq!(world.inhibitor_count(), 2);

    // A second resume, with the inhibitor held, takes no second one.
    prepare_for_sleep(&logind, false);
    wait_until("the second resume is relayed", || world.relays().len() == 3);
    assert_eq!(world.inhibitor_count(), 2, "a held inhibitor was taken again");
    assert_eq!(world.held_count(), 1, "an inhibitor leaked");
}

#[test]
fn a_lock_or_unlock_of_our_session_is_relayed_and_locks_nothing() {
    let bus = Bus::start();
    let (world, _service, logind) = started(&bus);

    session_signal(&logind, OWN_SESSION, "Lock");
    session_signal(&logind, OWN_SESSION, "Unlock");

    wait_until("both requests are relayed", || world.relays().len() == 2);
    assert_eq!(world.relays(), [Relay::Lock(true), Relay::Lock(false)]);
    assert_eq!(
        world.locks.load(Ordering::SeqCst),
        0,
        "the service must lock nothing itself"
    );
}

#[test]
fn a_lock_for_another_session_is_not_relayed() {
    let bus = Bus::start();
    let (world, _service, logind) = started(&bus);

    session_signal(&logind, OTHER_SESSION, "Lock");
    session_signal(&logind, OWN_SESSION, "Lock");
    // One connection delivers in order, so a Lock for the other session would reach the service before ours: one relay
    // once ours has arrived means it was not relayed.
    wait_until("our own session's lock is relayed", || !world.relays().is_empty());
    assert_eq!(world.relays(), [Relay::Lock(true)]);
}

#[test]
fn a_restarted_logind_gets_a_new_inhibitor() {
    let bus = Bus::start();
    let (world, _service, logind) = started(&bus);

    drop(logind);
    let logind = fake_logind(bus.address(), world.clone());

    wait_until("the service takes an inhibitor from the new logind", || {
        world.inhibitor_count() == 2 && world.newest_inhibitor_held()
    });
    assert_eq!(world.held_count(), 1, "the old inhibitor is still held");
    // The new watch relays what the new logind says.
    session_signal(&logind, OWN_SESSION, "Lock");
    wait_until("the new logind's lock is relayed", || !world.relays().is_empty());
}

/// Relays a sleep, and lets the compositor say the session may sleep, so the inhibitor is released.
fn slept(world: &World, service: &ScreenSaver, logind: &Connection) {
    prepare_for_sleep(logind, true);
    wait_until("the sleep is relayed", || !world.relays().is_empty());
    finish(service, world.newest_operation());
    wait_until("the inhibitor is released", || !world.newest_inhibitor_held());
}

#[test]
fn a_watch_that_ends_during_a_sleep_relays_the_resume_it_missed() {
    let bus = Bus::start();
    let (world, service, logind) = started(&bus);
    slept(&world, &service, &logind);

    // logind leaves before it says the machine woke: the resume never comes on this watch.
    drop(logind);
    let _logind = fake_logind(bus.address(), world.clone());

    wait_until("the missed resume is relayed", || {
        world
            .relays()
            .iter()
            .any(|relay| matches!(relay, Relay::Sleep { starting: false, .. }))
    });
    wait_until("a new inhibitor is held for the next sleep", || {
        world.held_count() == 1 && world.inhibitor_count() == 2
    });
}

#[test]
fn an_inhibitor_refused_after_a_resume_is_taken_again() {
    let bus = Bus::start();
    let (world, service, logind) = started(&bus);
    slept(&world, &service, &logind);
    world.refuse_inhibits.store(1, Ordering::SeqCst);

    prepare_for_sleep(&logind, false);

    wait_until("the resume is relayed", || world.relays().len() == 2);
    wait_until("an inhibitor is held for the next sleep", || world.held_count() == 1);
    assert_eq!(world.inhibitor_count(), 2, "one refused take, then one held");
}
