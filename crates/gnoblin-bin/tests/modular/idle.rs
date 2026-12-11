//! The `idle` plugin's block of `config.kdl`: after the time it sets without input the monitors are switched off and the session is
//! locked, and the next input lights the monitors again; before the machine sleeps, and when logind asks, the session is locked. What
//! the tests read is the compositor's tree: each `screen` node's `powered` and the `lock` node's `state`.
//!
//! The sleep tests run the whole chain on a guardian session: a fake logind on a private bus that stands for the system bus
//! (`DBUS_SYSTEM_BUS_ADDRESS`), the services role holding its sleep inhibitor and relaying what the fake says, the compositor's
//! sleep gate, and the bundled `idle` plugin deciding. The inhibitor is one end of a socket pair the fake handed out, so "the
//! services role holds it" is "the fake's end has not seen end of file".

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_lite::future::block_on;
use gnoblin_service_testkit::Bus;
use zbus::connection::Builder;
use zbus::{Connection, OwnedFd, OwnedObjectPath, fdo};

use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, Typist};
use crate::support::snapshot;

use super::bundled_plugins::{start, start_with_env};
use super::desktop_windows::SCREEN;

/// The lock node's `state` before any lock.
const NOT_LOCKED: &str = "not-locked";

/// Whether every screen of the session reads `powered` as `on` (a screen that never had it written is on).
fn screens_powered(session: &Gnoblin, on: bool) -> bool {
    let nodes = snapshot(&session.ipc());
    let screens: Vec<_> = nodes.iter().filter(|node| node.class == "screen").collect();
    !screens.is_empty()
        && screens.iter().all(|screen| {
            screen
                .props
                .iter()
                .find(|prop| prop.key == "powered")
                .is_none_or(|prop| prop.value_bool)
                == on
        })
}

/// The `lock` node's `state`, or [`NOT_LOCKED`] when the tree has no lock node or the node has no state.
fn lock_state(session: &Gnoblin) -> String {
    snapshot(&session.ipc())
        .iter()
        .find(|node| node.class == "lock")
        .and_then(|lock| lock.props.iter().find(|prop| prop.key == "state"))
        .map_or_else(|| NOT_LOCKED.to_owned(), |prop| prop.value_text.clone())
}

#[test]
fn blank_after_switches_the_monitors_off_and_input_lights_them_and_lock_after_locks() {
    let (_prefix, mut session) = start("idle {\n    blank-after 1\n    lock-after 3\n}\n");
    session.wait_log("the idle plugin read its block", |line| {
        line.contains("idle: lock after 3 s, blank after 1 s")
    });
    session.wait_for("the monitors are switched off", |session| {
        screens_powered(session, false)
    });
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(100, 100);
    session.wait_for("the pointer's move lights the monitors", |session| {
        screens_powered(session, true)
    });
    session.wait_for("the session is locked", |session| lock_state(session) == "locked");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_timer_with_a_mistake_is_off_and_the_mistake_is_logged_at_its_line() {
    let (_prefix, mut session) = start("idle {\n    lock-after 0\n}\n");
    session.wait_log("the idle plugin read its block", |line| {
        line.contains("idle: lock after never, blank after never")
    });
    session.wait_log("the mistake, at its line", |line| {
        line.contains("config.kdl:2") && line.contains("`lock-after` takes a number of seconds above 0")
    });
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(screens_powered(&session, true), "no timer switched a monitor off");
    assert_eq!(lock_state(&session), NOT_LOCKED, "no timer locked the session");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_shortcut_calling_idle_toggle_holds_the_session_awake_and_a_second_press_lets_it_lock() {
    const KEY_Z: u32 = 44;
    let (_prefix, mut session) =
        start("idle {\n    lock-after 2\n}\nshortcuts {\n    stay-awake binding=\"Alt+z\" call=\"idle::toggle\"\n}\n");
    session.wait_log("the idle plugin read its block", |line| {
        line.contains("idle: lock after 2 s, blank after never")
    });
    session.wait_log("the shortcut is bound", |line| line.contains("shortcuts: 1 bound"));
    let mut keys = Typist::connect(&session.wayland());
    keys.alt_plus(KEY_Z);
    session.wait_log("the first press holds the session awake", |line| {
        line.contains("idle: the session is held awake (idle::toggle)")
    });
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert_eq!(lock_state(&session), NOT_LOCKED, "the held session locked");
    keys.alt_plus(KEY_Z);
    session.wait_log("the second press lets it idle", |line| {
        line.contains("idle: the session may idle again (idle::toggle)")
    });
    session.wait_for("the session is locked", |session| lock_state(session) == "locked");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
/// The session the fake reports for every process, so it is the session's own.
const OWN_SESSION: &str = "/org/freedesktop/login1/session/_31";
/// The fake's `InhibitDelayMaxSec`: longer than a test waits for anything (`PATIENCE`), so a release a test sees is the
/// session's answer, never the services role's bound. A loaded machine may take many seconds to show the lock on every
/// output, and that is not a failure.
const DELAY: Duration = Duration::from_secs(120);

/// The fake logind's manager: the members the services role uses.
struct FakeLogind {
    /// The fake's end of every inhibitor it handed out, oldest first.
    peers: Arc<Mutex<Vec<UnixStream>>>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeLogind {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, _pid: u32) -> fdo::Result<OwnedObjectPath> {
        OwnedObjectPath::try_from(OWN_SESSION.to_owned()).map_err(|error| fdo::Error::Failed(error.to_string()))
    }

    fn inhibit(&self, what: String, _who: String, _why: String, mode: String) -> fdo::Result<OwnedFd> {
        if what != "sleep" || mode != "delay" {
            return Err(fdo::Error::InvalidArgs(format!("unsupported inhibit {what} {mode}")));
        }
        let (peer, end) = UnixStream::pair().map_err(|error| fdo::Error::Failed(error.to_string()))?;
        self.peers.lock().expect("the peers").push(peer);
        Ok(OwnedFd::from(std::os::fd::OwnedFd::from(end)))
    }

    #[zbus(property, name = "InhibitDelayMaxUSec")]
    fn inhibit_delay_max_usec(&self) -> u64 {
        u64::try_from(DELAY.as_micros()).expect("the delay fits")
    }
}

/// A fake logind on its own bus, and the session started against it.
struct Sleeper {
    peers: Arc<Mutex<Vec<UnixStream>>>,
    logind: Connection,
    session: Gnoblin,
    _prefix: Prefix,
    _bus: Bus,
}

impl Sleeper {
    /// Starts the fake logind, then a session of the bundled plugins with `config`, and waits until the services role holds its
    /// sleep inhibitor.
    fn start(config: &str) -> Sleeper {
        Self::start_with_env(config, &[])
    }

    /// [`Sleeper::start`], with `env` added to the session's environment.
    fn start_with_env(config: &str, env: &[(&str, &str)]) -> Sleeper {
        let bus = Bus::start();
        let peers = Arc::new(Mutex::new(Vec::new()));
        let logind = block_on(
            Builder::address(bus.address())
                .name(LOGIND)
                .serve_at(
                    MANAGER_PATH,
                    FakeLogind {
                        peers: Arc::clone(&peers),
                    },
                )
                .build(),
        )
        .expect("the fake logind serves");
        let mut environment = vec![("DBUS_SYSTEM_BUS_ADDRESS", bus.address())];
        environment.extend_from_slice(env);
        let (prefix, mut session) = start_with_env(config, &environment);
        let mut sleeper = Sleeper {
            peers,
            logind,
            session: {
                session.wait_log("the idle plugin read its block", |line| {
                    line.contains("idle: lock after")
                });
                session
            },
            _prefix: prefix,
            _bus: bus,
        };
        let peers = Arc::clone(&sleeper.peers);
        sleeper
            .session
            .wait_for("the services role holds a sleep inhibitor", |_| held(&peers) == 1);
        sleeper
    }

    /// Emits `PrepareForSleep`, as logind does before the machine sleeps (`true`) and after it woke (`false`).
    fn prepare_for_sleep(&self, going_down: bool) {
        block_on(
            self.logind
                .emit_signal(None::<&str>, MANAGER_PATH, MANAGER, "PrepareForSleep", &going_down),
        )
        .expect("the signal is emitted");
    }

    /// Emits the session's `Lock`, as logind does for `loginctl lock-session`.
    fn lock_session(&self) {
        block_on(self.logind.emit_signal(None::<&str>, OWN_SESSION, SESSION, "Lock", &()))
            .expect("the signal is emitted");
    }

    /// How many inhibitors the fake handed out.
    fn taken(&self) -> usize {
        self.peers.lock().expect("the peers").len()
    }
}

/// How many of the inhibitors in `peers` the services role still holds. Nothing is ever written to them, so a held one reads
/// `WouldBlock` and a released one end of file.
fn held(peers: &Mutex<Vec<UnixStream>>) -> usize {
    let peers = peers.lock().expect("the peers");
    peers
        .iter()
        .filter(|peer| {
            peer.set_nonblocking(true).expect("a non-blocking peer");
            let mut byte = [0u8; 1];
            match (&**peer).read(&mut byte) {
                Ok(0) => false,
                Ok(_) => true,
                Err(error) => error.kind() == ErrorKind::WouldBlock,
            }
        })
        .count()
}

#[test]
fn before_the_machine_sleeps_the_session_locks_and_the_inhibitor_waits_for_the_cover() {
    let mut sleeper = Sleeper::start("idle {\n    lock-after 3600\n}\n");
    sleeper.session.wait_log("the defaults", |line| {
        line.contains("lock before sleep on, lock on request on")
    });

    let announced = Instant::now();
    sleeper.prepare_for_sleep(true);
    // Each reading takes the lock state first: a release seen after a reading that was not `locked` came before the cover was
    // on every output, unless the lock finished between the two reads, which the next reading then shows as `locked`.
    let peers = Arc::clone(&sleeper.peers);
    let mut readings = Vec::new();
    sleeper
        .session
        .wait_for("the services role releases its inhibitor", |session| {
            let lock = lock_state(session);
            let released = held(&peers) == 0;
            readings.push((lock, released));
            released
        });
    assert!(
        announced.elapsed() < DELAY / 2,
        "the sleep waited {:?}: the release came from the services role's bound, not the lock",
        announced.elapsed()
    );
    assert_eq!(lock_state(&sleeper.session), "locked", "{readings:?}");
    assert!(
        readings.iter().any(|(lock, released)| lock != "locked" && !released),
        "the inhibitor was never seen held while the lock went up: {readings:?}"
    );
    sleeper.session.wait_log("the plugin asked for the lock", |line| {
        line.contains("idle: the machine is about to sleep, so the session locks first")
    });

    sleeper.prepare_for_sleep(false);
    let peers = Arc::clone(&sleeper.peers);
    sleeper
        .session
        .wait_for("the services role holds a new inhibitor", |_| held(&peers) == 1);
    assert_eq!(sleeper.taken(), 2, "one inhibitor for the next sleep");
    assert!(sleeper.session.exited().is_none(), "{}", sleeper.session.log_text());
}

#[test]
fn with_both_switches_off_the_machine_sleeps_at_once_and_nothing_locks() {
    let mut sleeper = Sleeper::start("idle {\n    lock-before-sleep false\n    lock-on-request false\n}\n");
    sleeper.session.wait_log("the switches", |line| {
        line.contains("lock before sleep off, lock on request off")
    });

    // The lock request goes first: logind's signals reach the services role in order, so the sleep after it proves it was heard.
    sleeper.lock_session();
    let announced = Instant::now();
    sleeper.prepare_for_sleep(true);
    let peers = Arc::clone(&sleeper.peers);
    sleeper
        .session
        .wait_for("the services role releases its inhibitor", |_| held(&peers) == 0);
    assert!(
        announced.elapsed() < DELAY / 2,
        "the sleep waited {:?} with no plugin to wait for",
        announced.elapsed()
    );
    sleeper.prepare_for_sleep(false);
    let peers = Arc::clone(&sleeper.peers);
    sleeper
        .session
        .wait_for("the services role holds a new inhibitor", |_| held(&peers) == 1);
    assert_eq!(lock_state(&sleeper.session), NOT_LOCKED, "nothing asked for a lock");
    let log = sleeper.session.log_text();
    assert!(!log.contains("idle: logind asked for the lock"), "{log}");
    assert!(!log.contains("so the session locks first"), "{log}");
    assert!(sleeper.session.exited().is_none(), "{log}");
}

#[test]
fn a_lock_request_from_logind_locks_the_session() {
    let mut sleeper = Sleeper::start("idle {\n    lock-after 3600\n}\n");
    sleeper.lock_session();
    sleeper.session.wait_log("the plugin heard logind", |line| {
        line.contains("idle: logind asked for the lock")
    });
    sleeper
        .session
        .wait_for("the session is locked", |session| lock_state(session) == "locked");
    assert!(sleeper.session.exited().is_none(), "{}", sleeper.session.log_text());
}

/// The failure modes when the ScreenSaver names cannot be served, so the screensaver service's session-bus half is gone:
///
/// 1. The logind watch never starts, so no inhibitor is held and the machine sleeps at once with nothing told.
/// 2. The watch starts but plugins never hear `before_sleep`, so nothing locks before the sleep.
/// 3. The relayed sleep's completion no longer reaches the watch, so the inhibitor is held until logind's delay.
/// 4. The service takes the name from the client that owns it.
///
/// The test below covers all four: another client owns `org.freedesktop.ScreenSaver` on the session's own bus before the
/// session starts.
#[test]
fn with_the_screensaver_name_taken_the_sleep_still_reaches_plugins_and_waits_for_the_lock() {
    let session_bus = Bus::start();
    // The owner does not let the name be taken over, as a screen saver of another desktop would not.
    let owner = block_on(
        Builder::address(session_bus.address())
            .allow_name_replacements(false)
            .name("org.freedesktop.ScreenSaver")
            .build(),
    )
    .expect("another client owns the ScreenSaver name");
    // Failure mode 1: `start` waits until the services role holds a sleep inhibitor.
    let mut sleeper = Sleeper::start_with_env(
        "idle {\n    lock-after 3600\n}\n",
        &[("DBUS_SESSION_BUS_ADDRESS", session_bus.address())],
    );
    let announced = Instant::now();
    sleeper.prepare_for_sleep(true);
    // Failure mode 2: the plugin hears the sleep and asks for the lock.
    sleeper.session.wait_log("the plugin heard the sleep", |line| {
        line.contains("idle: the machine is about to sleep, so the session locks first")
    });
    // Failure mode 3: the inhibitor goes once the lock is on every output, before logind's delay. Each reading takes the lock
    // state first and then the inhibitor, with the time since the sleep was announced.
    let peers = Arc::clone(&sleeper.peers);
    let mut readings = Vec::new();
    sleeper
        .session
        .wait_for("the services role releases its inhibitor", |session| {
            let lock = lock_state(session);
            let released = held(&peers) == 0;
            readings.push((announced.elapsed(), lock, released));
            released
        });
    assert!(
        announced.elapsed() < DELAY / 2,
        "the sleep waited {:?}, near logind's delay: {readings:?}",
        announced.elapsed()
    );
    assert_eq!(lock_state(&sleeper.session), "locked", "{readings:?}");
    // Failure mode 4: the name stays with the client that owned it.
    let dbus = block_on(fdo::DBusProxy::new(&owner)).expect("the bus's own interface");
    let holder = block_on(dbus.get_name_owner("org.freedesktop.ScreenSaver".try_into().expect("a bus name")))
        .expect("the name has an owner");
    assert_eq!(holder.as_str(), owner.unique_name().expect("a unique name").as_str());
    assert!(sleeper.session.exited().is_none(), "{}", sleeper.session.log_text());
}
