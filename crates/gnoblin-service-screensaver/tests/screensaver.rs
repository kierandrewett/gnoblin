//! The ScreenSaver service over a private bus: a real D-Bus client calls `Inhibit`,
//! `UnInhibit` and subscribes to `ActiveChanged`, while the compositor seam records what
//! the service tells it.
//!
//! Every test starts its own `dbus-daemon` (see `gnoblin-service-testkit`), so nothing here can
//! reach the developer's session bus. The caller is a real client connection, so the
//! method names, the argument signatures and the sender a call is attributed to are the
//! ones a media player or a video player uses. The compositor is the [`Compositor`] seam:
//! a recorder standing in for the compositor's `idle` and `lock` objects.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_io::Timer;
use futures_lite::StreamExt;
use gnoblin_client::SessionLock;
use gnoblin_service_screensaver::{BUS_NAME, Compositor, PATHS, ScreenSaver};
use gnoblin_service_testkit::Bus;
use zbus::Connection;
use zbus::connection::Builder;

/// How long a test waits for the service to act on a bus event.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The GNOME screen saver name and object path, as GNOME Shell and its clients use them.
const GNOME_NAME: &str = "org.gnome.ScreenSaver";
const GNOME_PATH: &str = "/org/gnome/ScreenSaver";

/// The compositor's hold names, in the order the service set them.
#[derive(Clone, Default)]
struct Recorder {
    holds: Arc<Mutex<Vec<String>>>,
    lock_calls: Arc<AtomicUsize>,
}

impl Recorder {
    fn holds(&self) -> Vec<String> {
        self.holds.lock().unwrap().clone()
    }

    fn lock_count(&self) -> usize {
        self.lock_calls.load(Ordering::SeqCst)
    }
}

impl Compositor for Recorder {
    fn idle_ms(&self) -> Result<u64, String> {
        Ok(0)
    }

    fn lock_state(&self) -> Result<Option<SessionLock>, String> {
        Ok(Some(SessionLock::NotLocked))
    }

    fn lock(&self) -> Result<(), String> {
        self.lock_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn inhibit(&self, holder: &str) -> Result<(), String> {
        self.holds.lock().unwrap().push(holder.to_owned());
        Ok(())
    }

    fn uninhibit(&self, holder: &str) -> Result<(), String> {
        self.holds.lock().unwrap().retain(|held| held != holder);
        Ok(())
    }

    fn relay_sleep(&self, _starting: bool) -> Result<gnoblin_model::OperationId, String> {
        Err("no logind in these tests".to_owned())
    }

    fn relay_lock(&self, _locking: bool) -> Result<(), String> {
        Err("no logind in these tests".to_owned())
    }
}

async fn connect(address: &str) -> Connection {
    Builder::address(address).build().await.expect("the private bus is up")
}

/// Serve the ScreenSaver interface on `address`, with `recorder` as the compositor. The
/// returned service is the handle a test feeds lock observations through.
fn serve(address: &str, recorder: Recorder) -> (Connection, ScreenSaver) {
    let service = ScreenSaver::new(Box::new(recorder));
    let server = service
        .register(Builder::address(address))
        .expect("the service registers on the bus");
    (server, service)
}

/// A client's unique name and its connection, on its own connection to the bus.
fn caller(address: &str) -> (Connection, String) {
    let client = zbus::block_on(connect(address));
    let unique = client
        .unique_name()
        .expect("a connected client has a unique name")
        .to_string();
    (client, unique)
}

/// Poll `condition` until it holds, failing the test at the deadline.
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !condition() {
        assert!(Instant::now() < deadline, "the service never reached: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// [`gnoblin_service_testkit::within`] with this file's [`TIMEOUT`]: the GNOME SetActive test below bounds each of its
/// bus steps with it.
fn within<T: Send + 'static>(what: &str, step: impl FnOnce() -> T + Send + 'static) -> T {
    gnoblin_service_testkit::within(what, TIMEOUT, step)
}

/// A change of the lock node's `state`, as the services role delivers it.
fn lock_changed(locked: bool) -> SessionLock {
    if locked {
        SessionLock::Locked
    } else {
        SessionLock::NotLocked
    }
}

/// Wait for one `ActiveChanged`, and fail the test naming the wait when none arrives within [`TIMEOUT`].
async fn active_changed(stream: &mut zbus::proxy::SignalStream<'_>) -> bool {
    let message = futures_lite::future::or(stream.next(), async {
        Timer::after(TIMEOUT).await;
        None
    })
    .await
    .unwrap_or_else(|| panic!("ActiveChanged did not arrive within {TIMEOUT:?}"));
    message.body().deserialize().expect("ActiveChanged carries a boolean")
}

#[test]
fn an_inhibit_over_the_bus_holds_the_compositor_until_uninhibit() {
    // The failure mode: a player asks the desktop to stay awake and the compositor never
    // hears about it, so the screen blanks over a film. The hold reaches the compositor
    // under the sender's name, and UnInhibit releases exactly that hold.
    let bus = Bus::start();
    let recorder = Recorder::default();
    let (_server, _service) = serve(bus.address(), recorder.clone());
    let (client, unique) = caller(bus.address());

    let proxy = zbus::block_on(zbus::Proxy::new(&client, BUS_NAME, PATHS[0], BUS_NAME)).expect("the proxy is built");
    let cookie: u32 =
        zbus::block_on(proxy.call("Inhibit", &("player", "playing"))).expect("the service accepts the inhibit");
    assert_eq!(recorder.holds(), vec![format!("{unique}:{cookie}")]);

    zbus::block_on(proxy.call_method("UnInhibit", &(cookie,))).expect("the service accepts the release");
    assert!(recorder.holds().is_empty(), "UnInhibit released the compositor's hold");
}

#[test]
fn an_uninhibit_for_a_foreign_cookie_is_access_denied() {
    // The failure mode: a second client releases a cookie it never got, and the service
    // reports success while the owner's hold is gone, so the owner's playback stops
    // keeping the screen awake without its knowledge. The refusal is an error on the bus
    // and leaves the owner's hold in place. An unheld cookie is refused the same way.
    let bus = Bus::start();
    let recorder = Recorder::default();
    let (_server, _service) = serve(bus.address(), recorder.clone());
    let (owner, owner_unique) = caller(bus.address());
    let (intruder, _) = caller(bus.address());

    let owned = zbus::block_on(zbus::Proxy::new(&owner, BUS_NAME, PATHS[0], BUS_NAME)).expect("the proxy is built");
    let foreign =
        zbus::block_on(zbus::Proxy::new(&intruder, BUS_NAME, PATHS[0], BUS_NAME)).expect("the proxy is built");
    let cookie: u32 = zbus::block_on(owned.call("Inhibit", &("player", "playing"))).expect("inhibit");

    for unheld in [cookie, cookie + 100] {
        let error = zbus::block_on(foreign.call_method("UnInhibit", &(unheld,)))
            .expect_err("a cookie another sender holds, or nobody holds, is refused");
        // zbus turns the standard org.freedesktop.DBus.Error names into its FDO variant, so a
        // MethodError match would never see this reply and the assertion would be vacuous.
        match error {
            zbus::Error::FDO(fdo) => {
                assert!(matches!(*fdo, zbus::fdo::Error::AccessDenied(_)), "got {fdo}");
            }
            other => panic!("expected AccessDenied, got {other}"),
        }
    }
    assert_eq!(recorder.holds(), vec![format!("{owner_unique}:{cookie}")]);

    zbus::block_on(owned.call_method("UnInhibit", &(cookie,))).expect("the owner releases its own hold");
    assert!(recorder.holds().is_empty());
}

#[test]
fn a_sender_leaving_the_bus_releases_its_holds_in_the_compositor() {
    // The failure mode: a player crashes while inhibiting, and the desktop never sleeps
    // again because nobody sent UnInhibit. The service watches the bus for the sender
    // leaving and releases every hold it made for that sender.
    let bus = Bus::start();
    let recorder = Recorder::default();
    let (_server, _service) = serve(bus.address(), recorder.clone());
    let (client, unique) = caller(bus.address());
    let (other, other_unique) = caller(bus.address());

    let proxy = zbus::block_on(zbus::Proxy::new(&client, BUS_NAME, PATHS[1], BUS_NAME)).expect("the proxy is built");
    let kept = zbus::block_on(zbus::Proxy::new(&other, BUS_NAME, PATHS[1], BUS_NAME)).expect("the proxy is built");
    let _: u32 = zbus::block_on(proxy.call("Inhibit", &("player", "playing"))).expect("inhibit");
    let other_cookie: u32 = zbus::block_on(kept.call("Inhibit", &("video", "watching"))).expect("inhibit");
    assert_eq!(recorder.holds().len(), 2);

    drop(proxy);
    drop(client);
    wait_until("the departed sender's hold is released", || {
        recorder.holds() == vec![format!("{other_unique}:{other_cookie}")]
    });
    assert!(!recorder.holds().iter().any(|hold| hold.starts_with(&unique)));
}

#[test]
fn active_changed_reaches_a_subscriber_once_per_change() {
    // The failure mode: `ActiveChanged` was declared and never emitted, so a locker that
    // subscribes never learns the session locked. Each real change reaches the subscriber
    // once and in order, and a repeat of the state already announced emits nothing, so
    // the next signal is the next real change.
    let bus = Bus::start();
    let (server, service) = serve(bus.address(), Recorder::default());
    let destination = server
        .unique_name()
        .expect("a connected server has a unique name")
        .to_string();
    let (client, _) = caller(bus.address());

    let received = zbus::block_on(async {
        let proxy = zbus::Proxy::new(&client, destination.as_str(), PATHS[0], BUS_NAME)
            .await
            .expect("the proxy is built");
        let mut stream = proxy
            .receive_signal("ActiveChanged")
            .await
            .expect("the caller subscribes to the signal");

        // The compositor reports the lock twice with the same value, then unlocks. The
        // service must publish for the first change only, then for the unlock.
        for locked in [true, true, false] {
            if let Some(active) = service.observe(lock_changed(locked)) {
                ScreenSaver::publish(&server, active);
            }
        }

        // Read exactly the two changes the service should announce. A duplicate `true` would arrive as the second signal and fail
        // the comparison.
        let mut seen = Vec::new();
        for _ in 0..2 {
            seen.push(active_changed(&mut stream).await);
        }
        // Signals arrive in the order they were sent, so a stray one after the unlock would arrive before this change: lock again,
        // and the next signal must be that change.
        if let Some(active) = service.observe(lock_changed(true)) {
            ScreenSaver::publish(&server, active);
        }
        seen.push(active_changed(&mut stream).await);
        seen
    });

    assert_eq!(received, vec![true, false, true]);
}

/// A stand-in for GNOME Shell: it serves `org.gnome.ScreenSaver` and counts the `Lock` calls
/// it answers. It claims its name without `ALLOW_REPLACEMENT`, as GNOME Shell does.
#[derive(Clone)]
struct SquatterLock {
    locks: Arc<AtomicUsize>,
}

#[zbus::interface(name = "org.gnome.ScreenSaver")]
impl SquatterLock {
    fn lock(&self) {
        self.locks.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn a_gnome_client_lock_locks_the_compositor() {
    // The failure mode: GNOME clients (gsd, GNOME Shell extensions) call
    // org.gnome.ScreenSaver.Lock. With no GNOME interface served the call fails, and the user
    // who asked for a lock stays unlocked.
    let bus = Bus::start();
    let recorder = Recorder::default();
    let (_server, _service) = serve(bus.address(), recorder.clone());
    let (client, _) = caller(bus.address());
    let gnome =
        zbus::block_on(zbus::Proxy::new(&client, GNOME_NAME, GNOME_PATH, GNOME_NAME)).expect("the proxy is built");

    let (): () = zbus::block_on(gnome.call("Lock", &())).expect("the service accepts the lock");
    assert_eq!(recorder.lock_count(), 1);
}

#[test]
fn gnome_get_active_reports_the_same_lock_state_as_freedesktop() {
    // The failure mode: the two names answer from different state, so a GNOME client reads
    // "unlocked" while the session is locked. Both answer the folded lock object.
    let bus = Bus::start();
    let (_server, service) = serve(bus.address(), Recorder::default());
    let (client, _) = caller(bus.address());
    let gnome =
        zbus::block_on(zbus::Proxy::new(&client, GNOME_NAME, GNOME_PATH, GNOME_NAME)).expect("the proxy is built");
    let freedesktop =
        zbus::block_on(zbus::Proxy::new(&client, BUS_NAME, PATHS[0], BUS_NAME)).expect("the proxy is built");

    let unlocked: bool = zbus::block_on(gnome.call("GetActive", &())).expect("GetActive answers");
    assert!(!unlocked);

    assert_eq!(service.observe(lock_changed(true)), Some(true));
    let locked_gnome: bool = zbus::block_on(gnome.call("GetActive", &())).expect("GetActive answers");
    let locked_freedesktop: bool = zbus::block_on(freedesktop.call("GetActive", &())).expect("GetActive answers");
    assert_eq!((locked_gnome, locked_freedesktop), (true, true));
}

#[test]
fn gnome_get_active_time_follows_the_lock_like_freedesktop() {
    // The failure mode: GetActiveTime is missing from the GNOME name, so a client that reads
    // how long the session has been locked gets an error instead of the same seconds.
    let bus = Bus::start();
    let (_server, service) = serve(bus.address(), Recorder::default());
    let (client, _) = caller(bus.address());
    let gnome =
        zbus::block_on(zbus::Proxy::new(&client, GNOME_NAME, GNOME_PATH, GNOME_NAME)).expect("the proxy is built");
    let freedesktop =
        zbus::block_on(zbus::Proxy::new(&client, BUS_NAME, PATHS[0], BUS_NAME)).expect("the proxy is built");

    let idle: u32 = zbus::block_on(gnome.call("GetActiveTime", &())).expect("GetActiveTime answers");
    assert_eq!(idle, 0);

    let (): () = zbus::block_on(gnome.call("Lock", &())).expect("the service accepts the lock");
    assert_eq!(service.observe(lock_changed(true)), Some(true));
    let gnome_seconds: u32 = zbus::block_on(gnome.call("GetActiveTime", &())).expect("answers");
    let freedesktop_seconds: u32 = zbus::block_on(freedesktop.call("GetActiveTime", &())).expect("answers");
    assert_eq!(gnome_seconds, freedesktop_seconds);
}

#[test]
fn gnome_set_active_true_requests_a_lock_and_false_is_refused() {
    // The failure mode: SetActive(false) from a GNOME client is accepted as an unlock, or
    // SetActive(true) is dropped. True asks for a lock; false is refused as the freedesktop
    // name refuses it.
    let bus = within("starting the private bus", Bus::start);
    let recorder = Recorder::default();
    let (address, served) = (bus.address().to_owned(), recorder.clone());
    let (_server, _service) = within("serving the ScreenSaver names", move || serve(&address, served));
    let address = bus.address().to_owned();
    let (client, _) = within("connecting the caller", move || caller(&address));
    let gnome = within("building the GNOME proxy", move || {
        zbus::block_on(zbus::Proxy::new(&client, GNOME_NAME, GNOME_PATH, GNOME_NAME)).expect("the proxy is built")
    });

    let proxy = gnome.clone();
    let (): () = within("SetActive(true)", move || {
        zbus::block_on(proxy.call("SetActive", &true))
    })
    .expect("SetActive(true) is accepted");
    assert_eq!(recorder.lock_count(), 1);

    let refused: zbus::Result<()> = within("SetActive(false)", move || {
        zbus::block_on(gnome.call("SetActive", &false))
    });
    let error = refused.expect_err("SetActive(false) is refused");
    assert!(error.to_string().contains("NotSupported"), "{error}");
    assert_eq!(recorder.lock_count(), 1);
}

#[test]
fn gnome_active_changed_reaches_a_subscriber_once_per_change() {
    // The failure mode: ActiveChanged is emitted only on the freedesktop name, so a GNOME
    // subscriber (gsd, the plugin) never learns the session locked. Each real change reaches
    // the GNOME subscriber once, in order, like the freedesktop one.
    let bus = Bus::start();
    let (server, service) = serve(bus.address(), Recorder::default());
    let destination = server
        .unique_name()
        .expect("a connected server has a unique name")
        .to_string();
    let (client, _) = caller(bus.address());
    let proxy = zbus::block_on(zbus::Proxy::new(&client, destination.as_str(), GNOME_PATH, GNOME_NAME))
        .expect("the proxy is built");
    let mut stream =
        zbus::block_on(proxy.receive_signal("ActiveChanged")).expect("the caller subscribes to the signal");

    // Publish from outside any async block: the emit is itself a blocking call.
    for locked in [true, true, false] {
        if let Some(active) = service.observe(lock_changed(locked)) {
            ScreenSaver::publish(&server, active);
        }
    }

    let mut seen = zbus::block_on(async {
        let mut seen = Vec::new();
        for _ in 0..2 {
            seen.push(active_changed(&mut stream).await);
        }
        seen
    });
    // Signals arrive in the order they were sent, so a stray one after the unlock would arrive before this change: lock again, and the
    // next signal must be that change.
    if let Some(active) = service.observe(lock_changed(true)) {
        ScreenSaver::publish(&server, active);
    }
    seen.push(zbus::block_on(active_changed(&mut stream)));

    assert_eq!(seen, vec![true, false, true]);
}

#[test]
fn a_gnome_name_held_by_another_owner_is_not_taken() {
    // The failure mode: the adapter takes org.gnome.ScreenSaver from the owner that holds it
    // (GNOME Shell), so the owner's clients reach the adapter's lock or the owner is
    // displaced. The name stays with its owner, and the freedesktop name is still served.
    let bus = Bus::start();
    let squatter_locks = Arc::new(AtomicUsize::new(0));
    let owner = zbus::block_on(
        Builder::address(bus.address())
            .serve_at(
                GNOME_PATH,
                SquatterLock {
                    locks: squatter_locks.clone(),
                },
            )
            .build(),
    )
    .expect("the other owner connects and serves its interface");
    zbus::block_on(owner.request_name_with_flags(GNOME_NAME, zbus::fdo::RequestNameFlags::DO_NOT_QUEUE))
        .expect("the other owner holds the name");

    let recorder = Recorder::default();
    let (_server, _service) = serve(bus.address(), recorder.clone());
    let (client, _) = caller(bus.address());
    let gnome =
        zbus::block_on(zbus::Proxy::new(&client, GNOME_NAME, GNOME_PATH, GNOME_NAME)).expect("the proxy is built");
    let freedesktop =
        zbus::block_on(zbus::Proxy::new(&client, BUS_NAME, PATHS[0], BUS_NAME)).expect("the proxy is built");

    let (): () = zbus::block_on(gnome.call("Lock", &())).expect("the owner answers the lock");
    assert_eq!(squatter_locks.load(Ordering::SeqCst), 1);
    assert_eq!(recorder.lock_count(), 0);

    let (): () = zbus::block_on(freedesktop.call("Lock", &())).expect("the service accepts the lock");
    assert_eq!(recorder.lock_count(), 1);
}
