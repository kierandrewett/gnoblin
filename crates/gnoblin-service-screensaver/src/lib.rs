//! `org.freedesktop.ScreenSaver`, served from the services role.
//!
//! Clients such as media players call `Inhibit` while they play, and screen lockers
//! and idle daemons ask `GetActive` and `GetSessionIdleTime`. The service answers from
//! the compositor's `idle` and `lock` objects. It keeps the inhibit table itself, so a
//! cookie is checked here before the compositor's hold is released.
//!
//! # Holds in the compositor
//!
//! Each `Inhibit` records a hold named `<sender>:<cookie>` through the idle object's
//! `inhibit` method, and `UnInhibit`, or the sender leaving the bus, releases it through
//! `uninhibit`. While any hold is set the compositor does not fire idle notifications.
//! A hold the compositor refuses fails the `Inhibit` call and is not recorded here.
//!
//! # Lock state
//!
//! The lock object is read once when the service starts, and its later `locked` changes
//! arrive as observations, which [`ScreenSaver::observe`] folds. `GetActive` answers from
//! that folded state and makes no compositor call of its own, since a per-call snapshot
//! subscribes afresh each time. `ActiveChanged` is emitted only when the folded state
//! changes. `SetActive(true)` requests a lock and answers `true` once the compositor
//! confirms it. `SetActive(false)` is refused, since clients cannot unlock the session
//! through this service. `Lock` asks the compositor and succeeds only once the compositor
//! confirms the session locked, within its bound; a refusal, a failed cover or a timeout
//! is a D-Bus error. `SimulateUserActivity` is refused, since the schema declares no
//! member for it.
//!
//! # logind
//!
//! [`start`] also follows logind on the system bus, see [`logind`]. The service keeps the mechanism: the logind connection and
//! a sleep delay inhibitor. It decides nothing about locking: it relays `PrepareForSleep` and this session's `Lock` and `Unlock`
//! to plugins as signals of the compositor's `session` object, and the bundled `idle` plugin decides whether to lock. On
//! `PrepareForSleep(true)` the inhibitor is released once the compositor says the session may sleep (no plugin's sleep delay
//! stands and no lock is going up), or when logind's own delay is about to run out. With no system bus or no logind the
//! service serves without this, and logs that it does.
//!
//! # Failure modes first
//!
//! 1. **An `UnInhibit` for a cookie nobody holds, or one another sender owns** is refused
//!    with `AccessDenied` and changes nothing:
//!    `tests::an_unknown_or_foreign_cookie_is_refused`, and over the bus
//!    `tests/screensaver.rs::an_uninhibit_for_a_foreign_cookie_is_access_denied`.
//! 2. **A sender leaves the bus** and its inhibits go with it, in the table and in the
//!    compositor, so a crashed player cannot hold the screen awake:
//!    `tests::a_departed_sender_releases_its_inhibits` and
//!    `tests::a_departed_sender_releases_its_holds_in_the_compositor`.
//! 3. **A sender holds 64 inhibits** and asks for a 65th: refused with `LimitsExceeded`,
//!    and the other senders are unaffected: `tests::the_65th_inhibit_from_one_sender_is_refused`.
//! 4. **`Lock` is called** and reaches the compositor's lock method exactly once:
//!    `tests::lock_calls_the_compositor_once`. A lock the compositor does not confirm is a
//!    D-Bus error, never success: `tests::a_lock_the_compositor_does_not_confirm_is_an_error`.
//!    A confirmed lock starts the clock: `tests::a_confirmed_lock_starts_the_clock`.
//! 5. **`SetActive(true)` is called**: a confirmed lock answers `true`
//!    (`tests::set_active_true_requests_a_lock`), and a refused lock is an error, never
//!    `false` (`tests::a_refused_set_active_lock_is_an_error`).
//! 6. **`SetActive(false)` is called**: refused with `NotSupported`:
//!    `tests::set_active_false_is_not_supported`.
//! 7. **The lock changes**: `ActiveChanged` is emitted once per change and never for a
//!    repeat: `tests::a_lock_change_is_emitted_once`, and over the bus
//!    `tests/screensaver.rs::active_changed_reaches_a_subscriber_once_per_change`.
//! 8. **The lock object is absent or unreadable**: `GetActive` fails rather than reporting
//!    unlocked, since nothing told us the state: `tests::a_missing_lock_object_fails_closed`.
//! 9. **The compositor's idle object is missing**: the call fails rather than reporting
//!    zero idle time, which would say the user is active when nothing told us:
//!    `tests::a_missing_idle_object_fails_closed`.
//! 10. **The compositor refuses a hold** (its cap is reached): the `Inhibit` call fails and
//!     no inhibit is recorded, so the sender's cookie count is not inflated:
//!     `tests::a_refused_inhibit_leaves_no_entry`.
//! 11. **The machine is about to sleep**: the sleep is relayed while the delay inhibitor is held, and the inhibitor is released
//!     only when the compositor says the session may sleep:
//!     `tests/logind.rs::a_sleep_is_relayed_and_held_until_the_session_may_sleep`. Nothing answering (no outputs to cover, a
//!     hung plugin) holds it only until logind's delay is about to run out, and that is logged:
//!     `tests/logind.rs::an_unanswered_sleep_releases_the_inhibitor_before_loginds_delay_runs_out`. A relay the compositor
//!     refuses releases it at once: `tests/logind.rs::a_refused_relay_releases_the_inhibitor_at_once`. A resume relays
//!     `after_sleep` and takes the inhibitor again, once:
//!     `tests/logind.rs::a_resume_takes_the_inhibitor_again_once_and_relays_it`.
//! 12. **logind asks for our session to lock or unlock** (`loginctl lock-session`, `unlock-session`): it is relayed and locks
//!     nothing here, and a request for another session is not relayed:
//!     `tests/logind.rs::a_lock_or_unlock_of_our_session_is_relayed_and_locks_nothing` and
//!     `tests/logind.rs::a_lock_for_another_session_is_not_relayed`.
//! 13. **A GNOME client calls `Lock`, `GetActive`, `GetActiveTime` or `SetActive`** on
//!     `org.gnome.ScreenSaver`: the call reaches the same lock state as the freedesktop name:
//!     `tests/screensaver.rs::a_gnome_client_lock_locks_the_compositor`,
//!     `tests/screensaver.rs::gnome_get_active_reports_the_same_lock_state_as_freedesktop`,
//!     `tests/screensaver.rs::gnome_get_active_time_follows_the_lock_like_freedesktop` and
//!     `tests/screensaver.rs::gnome_set_active_true_requests_a_lock_and_false_is_refused`.
//! 14. **Another owner holds `org.gnome.ScreenSaver`**: this service refuses the name with a
//!     named log and does not take it, so the other owner's clients keep reaching it:
//!     `tests/screensaver.rs::a_gnome_name_held_by_another_owner_is_not_taken`.
//! 15. **The lock changes while the GNOME name is served**: `ActiveChanged` is emitted once
//!     per change on the GNOME path too:
//!     `tests/screensaver.rs::gnome_active_changed_reaches_a_subscriber_once_per_change`.
//! 16. **logind restarts, or the system bus connection ends**: the watch starts again and takes a new inhibitor:
//!     `tests/logind.rs::a_restarted_logind_gets_a_new_inhibitor`. One that ends between a sleep and its resume relays the
//!     resume itself, so plugins take their delays for the next sleep:
//!     `tests/logind.rs::a_watch_that_ends_during_a_sleep_relays_the_resume_it_missed`. An inhibitor logind refuses after a
//!     resume is taken again by a new watch: `tests/logind.rs::an_inhibitor_refused_after_a_resume_is_taken_again`.
//! 17. **The ScreenSaver names cannot be served** (no session bus, or a registration refused): the logind watch runs all the
//!     same, since [`start`] starts it before it reaches the session bus.
//!
//! # The GNOME name
//!
//! `org.gnome.ScreenSaver` is served at [`GNOME_PATH`] with the same state. The name is
//! requested without queueing, so when another owner holds it this service logs the
//! refusal and serves only the freedesktop name. The freedesktop name never depends on it.

pub mod logind;

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use futures_lite::StreamExt;

use gnoblin_client::SessionLock;
use gnoblin_model::{Fields, Observation, OperationId, OperationOutcome, TypeKey, Value};
use gnoblin_service_core::Host;
use zbus::connection::Builder;
use zbus::fdo;
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface};

gnoblin_log::logger!(log = "screensaver");

/// The well-known name this service owns on the session bus.
pub const BUS_NAME: &str = "org.freedesktop.ScreenSaver";
/// The two object paths the interface is served on, as clients use both.
pub const PATHS: [&str; 2] = ["/org/freedesktop/ScreenSaver", "/ScreenSaver"];
/// The GNOME name and path, served on the same state as the freedesktop name when this
/// service wins the name.
pub const GNOME_BUS_NAME: &str = "org.gnome.ScreenSaver";
/// The object path of the GNOME name.
pub const GNOME_PATH: &str = "/org/gnome/ScreenSaver";
/// How long `Lock` waits for the lock node to reach `locked` before it reports a failure, so a caller never
/// takes a queued request for a protected screen.
pub const LOCK_CONFIRM: std::time::Duration = std::time::Duration::from_secs(3);
/// How often the wait reads the lock node.
const LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(10);
/// The most inhibits one sender may hold at once.
pub const MAX_INHIBITS_PER_SENDER: usize = 64;

/// The compositor operations the service needs, behind a seam so tests can run without
/// a compositor.
pub trait Compositor: Send + Sync {
    /// Milliseconds since the last input event, from the `idle` object.
    fn idle_ms(&self) -> Result<u64, String>;
    /// The tree's lock node as the compositor publishes it now, or `None` when it publishes
    /// none. Read once when the service starts; later changes arrive as [`gnoblin_client::Event::Lock`].
    fn lock_state(&self) -> Result<Option<SessionLock>, String>;
    /// Ask the compositor to lock the session, and wait for it to confirm the lock. `Ok`
    /// means the lock node reached `locked`, which a covered, protected frame has proven; an
    /// error means the call was refused, the lock fell back to `not-locked`, or it did not
    /// confirm within [`LOCK_CONFIRM`].
    fn lock(&self) -> Result<(), String>;
    /// Hold the session awake under `holder`, a name unique among the service's holders.
    /// `Ok` means the compositor recorded the hold.
    fn inhibit(&self, holder: &str) -> Result<(), String>;
    /// Release the hold `holder` names. Releasing a name nothing holds is `Ok`.
    fn uninhibit(&self, holder: &str) -> Result<(), String>;
    /// Tell plugins that logind said the machine is about to sleep (`starting`) or has woken, as a signal of the
    /// compositor's `session` object. Returns the call's operation without waiting: for `starting` it finishes once the
    /// session may sleep (no sleep delay stands and no lock is going up), and its completion reaches
    /// [`ScreenSaver::observe_model`].
    fn relay_sleep(&self, starting: bool) -> Result<OperationId, String>;
    /// Tell plugins that logind asked for this session to be locked (`locking`) or unlocked. `Ok` means the compositor took
    /// the call; it locks and unlocks nothing itself.
    fn relay_lock(&self, locking: bool) -> Result<(), String>;
}

/// The inhibit table: the sender that holds each cookie. The application and reason are
/// only reported when the inhibit is made, so they are not kept here.
#[derive(Default, Debug)]
pub struct Inhibitors {
    next_cookie: u32,
    table: BTreeMap<u32, String>,
}

impl Inhibitors {
    /// Record an inhibit for `sender` and return its cookie.
    fn inhibit(&mut self, sender: &str) -> Result<u32, fdo::Error> {
        let held = self.table.values().filter(|owner| owner.as_str() == sender).count();
        if held >= MAX_INHIBITS_PER_SENDER {
            return Err(fdo::Error::LimitsExceeded(format!(
                "{sender} already holds {MAX_INHIBITS_PER_SENDER} inhibits"
            )));
        }
        self.next_cookie = self.next_cookie.wrapping_add(1).max(1);
        while self.table.contains_key(&self.next_cookie) {
            self.next_cookie = self.next_cookie.wrapping_add(1).max(1);
        }
        let cookie = self.next_cookie;
        self.table.insert(cookie, sender.to_owned());
        Ok(cookie)
    }

    /// Whether `sender` owns `cookie`. Anything it does not own is treated as unheld.
    fn owned_by(&self, sender: &str, cookie: u32) -> bool {
        self.table.get(&cookie).is_some_and(|owner| owner == sender)
    }

    /// Every cookie `sender` holds, for releasing a departed sender's holds.
    fn cookies_of(&self, sender: &str) -> Vec<u32> {
        self.table
            .iter()
            .filter(|(_, owner)| owner.as_str() == sender)
            .map(|(cookie, _)| *cookie)
            .collect()
    }

    /// Drop `cookie` from the table. Callers check ownership first.
    fn forget(&mut self, cookie: u32) {
        self.table.remove(&cookie);
    }
}

/// The screensaver service: the interface's state, shared between its object paths.
#[derive(Clone)]
pub struct ScreenSaver {
    inner: Arc<Core>,
}

/// The lock state the service follows, and the last one it emitted.
#[derive(Default)]
struct LockTracking {
    /// Whether the lock node covers the session, folded from its `state`, or `None` when no lock node is known.
    current: Option<bool>,
    /// The last state `observe` returned for emission, so a repeat emits nothing.
    published: Option<bool>,
}

/// The announced sleep the logind watch waits on: the relayed call's operation, and whether its completion was observed.
#[derive(Default)]
struct SleepWait {
    operation: Option<OperationId>,
    ready: bool,
}

struct Core {
    compositor: Box<dyn Compositor>,
    inhibitors: Mutex<Inhibitors>,
    locked_since: Mutex<Option<Instant>>,
    lock_state: Mutex<LockTracking>,
    sleep: Mutex<SleepWait>,
    /// Signalled when the announced sleep's completion is observed.
    sleep_ready: Condvar,
}

impl ScreenSaver {
    /// A service answering from `compositor`. The lock node is read once here, so the
    /// state is known before the first change arrives; the state read here is not
    /// announced, since nothing changed yet.
    pub fn new(compositor: Box<dyn Compositor>) -> ScreenSaver {
        let current = match compositor.lock_state() {
            Ok(state) => state.map(SessionLock::covers),
            Err(error) => {
                log::warn!(area = "services", %error, "the screensaver service cannot read the lock node");
                None
            }
        };
        ScreenSaver {
            inner: Arc::new(Core {
                compositor,
                inhibitors: Mutex::new(Inhibitors::default()),
                locked_since: Mutex::new(None),
                lock_state: Mutex::new(LockTracking {
                    current,
                    published: current,
                }),
                sleep: Mutex::new(SleepWait::default()),
                sleep_ready: Condvar::new(),
            }),
        }
    }

    fn inhibitors(&self) -> MutexGuard<'_, Inhibitors> {
        self.inner.inhibitors.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_tracking(&self) -> MutexGuard<'_, LockTracking> {
        self.inner.lock_state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fold one change of the lock node's `state`. `Some` means the folded state differs from the
    /// last state emitted, and the caller must publish it: `true` from the moment a lock is taken
    /// (`pending` already hides the desktop) until the cover is gone. `None` means nothing the
    /// signal reports changed.
    pub fn observe(&self, state: SessionLock) -> Option<bool> {
        let mut tracking = self.lock_tracking();
        let locked = state.covers();
        tracking.current = Some(locked);
        if tracking.published == Some(locked) {
            return None;
        }
        tracking.published = Some(locked);
        Some(locked)
    }

    /// Emit `ActiveChanged` with `active` on `connection`, from the freedesktop object path
    /// and, when this connection serves the GNOME name, from [`GNOME_PATH`] too. Each emit is
    /// logged on its own when refused. `GetActive` still answers the folded state, so the next
    /// change re-reports it.
    pub fn publish(connection: &Connection, active: bool) {
        let freedesktop = block_on(async {
            let emitter = SignalEmitter::new(connection, PATHS[0])?;
            ScreenSaver::active_changed(&emitter, active).await
        });
        if let Err(error) = freedesktop {
            log::warn!(area = "services", %error, "could not emit ActiveChanged");
        }
        let gnome_served = block_on(connection.object_server().interface::<_, GnomeScreenSaver>(GNOME_PATH)).is_ok();
        if !gnome_served {
            return;
        }
        let gnome = block_on(async {
            let emitter = SignalEmitter::new(connection, GNOME_PATH)?;
            GnomeScreenSaver::active_changed(&emitter, active).await
        });
        if let Err(error) = gnome {
            log::warn!(area = "services", %error, name = GNOME_BUS_NAME, "could not emit ActiveChanged");
        }
    }

    /// Record an inhibit and hold the session awake in the compositor under its holder
    /// name. The table lock is held across the compositor call, so a release of the same
    /// cookie cannot interleave. A refused hold leaves no entry behind.
    fn add_inhibit(&self, sender: &str) -> Result<u32, fdo::Error> {
        let mut table = self.inhibitors();
        let cookie = table.inhibit(sender)?;
        if let Err(error) = self.inner.compositor.inhibit(&holder_name(sender, cookie)) {
            table.forget(cookie);
            return Err(fdo::Error::Failed(format!(
                "the compositor refused the inhibit: {error}"
            )));
        }
        Ok(cookie)
    }

    /// Release a hold `sender` owns, in the compositor first. If the compositor refuses the
    /// release the entry stays, so the client can retry. A cookie `sender` does not own is
    /// refused with `AccessDenied`, and the table is left as it was.
    fn remove_inhibit(&self, sender: &str, cookie: u32) -> Result<(), fdo::Error> {
        let mut table = self.inhibitors();
        if !table.owned_by(sender, cookie) {
            return Err(fdo::Error::AccessDenied(format!(
                "cookie {cookie} is not an inhibit held by {sender}"
            )));
        }
        self.inner
            .compositor
            .uninhibit(&holder_name(sender, cookie))
            .map_err(|error| fdo::Error::Failed(format!("the compositor refused the release: {error}")))?;
        table.forget(cookie);
        Ok(())
    }

    /// Called when `sender` leaves the bus: releases every hold it owns in the compositor,
    /// so a vanished player cannot keep the session awake. A refusal is logged, since no
    /// client remains to retry it.
    pub fn release_sender(&self, sender: &str) {
        let mut table = self.inhibitors();
        for cookie in table.cookies_of(sender) {
            if let Err(error) = self.inner.compositor.uninhibit(&holder_name(sender, cookie)) {
                log::warn!(sender, cookie, %error, "the compositor refused to release a departed sender's hold");
            }
            table.forget(cookie);
        }
    }

    fn request_lock(&self) -> Result<(), fdo::Error> {
        self.inner.compositor.lock().map_err(fdo::Error::Failed)?;
        let mut since = self.inner.locked_since.lock().unwrap_or_else(PoisonError::into_inner);
        since.get_or_insert_with(Instant::now);
        Ok(())
    }

    /// Relay `PrepareForSleep(true)` and wait until the compositor says the session may sleep, or until `deadline`.
    /// `Ok(true)` is ready, `Ok(false)` is the deadline first. The wait is registered under its lock before the call goes
    /// out, and [`ScreenSaver::observe_model`] takes the same lock, so a completion read at once is not missed.
    ///
    /// # Errors
    ///
    /// The compositor refused the relay, or the connection failed.
    pub(crate) fn prepare_for_sleep(&self, deadline: Instant) -> Result<bool, String> {
        let mut wait = self.inner.sleep.lock().unwrap_or_else(PoisonError::into_inner);
        *wait = SleepWait {
            operation: Some(self.inner.compositor.relay_sleep(true)?),
            ready: false,
        };
        loop {
            if wait.ready {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= deadline {
                wait.operation = None;
                return Ok(false);
            }
            wait = self
                .inner
                .sleep_ready
                .wait_timeout(wait, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Relay `PrepareForSleep(false)`: the machine woke, or the sleep did not happen.
    ///
    /// # Errors
    ///
    /// The compositor refused the relay, or the connection failed.
    pub(crate) fn resumed(&self) -> Result<(), String> {
        self.inner.compositor.relay_sleep(false).map(drop)
    }

    /// Relay logind's `Lock` (`locking`) or `Unlock` for this session.
    ///
    /// # Errors
    ///
    /// The compositor refused the relay, or the connection failed.
    pub(crate) fn relay_lock(&self, locking: bool) -> Result<(), String> {
        self.inner.compositor.relay_lock(locking)
    }

    /// Fold one change of the compositor's object graph: the completion of the announced sleep's call is what lets the
    /// logind watch release its inhibitor. Every other change is ignored.
    pub fn observe_model(&self, observation: &Observation) {
        let Observation::Finished { operation, .. } = observation else {
            return;
        };
        let mut wait = self.inner.sleep.lock().unwrap_or_else(PoisonError::into_inner);
        if wait.operation == Some(*operation) {
            wait.operation = None;
            wait.ready = true;
            self.inner.sleep_ready.notify_all();
        }
    }

    /// The folded lock state, or an error when no lock node has been observed.
    fn is_locked(&self) -> Result<bool, fdo::Error> {
        self.lock_tracking()
            .current
            .ok_or_else(|| fdo::Error::Failed("the compositor publishes no lock node".to_owned()))
    }

    fn active_seconds(&self) -> Result<u32, fdo::Error> {
        if !self.is_locked()? {
            return Ok(0);
        }
        let since = self.inner.locked_since.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(since.map_or(0, |since| u32::try_from(since.elapsed().as_secs()).unwrap_or(u32::MAX)))
    }

    fn idle_seconds(&self) -> Result<u32, fdo::Error> {
        let millis = self.inner.compositor.idle_ms().map_err(fdo::Error::Failed)?;
        Ok(u32::try_from(millis / 1000).unwrap_or(u32::MAX))
    }

    /// Serve the interface on both paths, own the bus name, and release the inhibits of
    /// each sender that leaves the bus. The GNOME name is claimed on a best-effort basis, see
    /// [`ScreenSaver::register_gnome`]. Returns the connection that serves.
    ///
    /// Both paths are served by the connection from the first message it reads, and the watch
    /// of the bus names is subscribed before the name is requested. A client that can call the
    /// service can therefore neither be dropped before the service listens nor leave before the
    /// service is told of it.
    pub fn register(&self, builder: Builder<'_>) -> zbus::Result<Connection> {
        let connection = block_on(
            PATHS
                .into_iter()
                .fold(builder, |builder, path| builder.serve_at(path, self.clone()))
                .build(),
        )?;
        let watch = block_on(async {
            let bus = fdo::DBusProxy::new(&connection).await?;
            let owners = bus.receive_name_owner_changed().await?;
            Ok::<_, zbus::Error>((bus, owners))
        });
        block_on(connection.request_name(BUS_NAME))?;
        self.register_gnome(&connection);
        match watch {
            Ok((bus, owners)) => {
                let service = self.clone();
                std::thread::Builder::new()
                    .name("screensaver-owners".to_owned())
                    .spawn(move || block_on(watch_owners(bus, owners, service)))
                    .map_err(|error| zbus::Error::InputOutput(Arc::new(error)))?;
            }
            Err(error) => {
                log::warn!(area = "services", %error, "cannot watch bus names, so inhibits outlive their senders");
            }
        }
        Ok(connection)
    }

    /// Serve `org.gnome.ScreenSaver` at [`GNOME_PATH`] when this connection wins the name.
    /// A name another owner holds stays with that owner, and this service does not queue for
    /// it, so the GNOME owner's clients keep reaching their own service. The freedesktop name
    /// is served either way, so a refusal here is logged and never fails [`ScreenSaver::register`].
    fn register_gnome(&self, connection: &Connection) {
        let reply = block_on(connection.request_name_with_flags(GNOME_BUS_NAME, fdo::RequestNameFlags::DO_NOT_QUEUE));
        match reply {
            Ok(fdo::RequestNameReply::PrimaryOwner | fdo::RequestNameReply::AlreadyOwner) => {
                let served = block_on(
                    connection
                        .object_server()
                        .at(GNOME_PATH, GnomeScreenSaver(self.clone())),
                );
                if let Err(error) = served {
                    log::warn!(area = "services", %error, name = GNOME_BUS_NAME, path = GNOME_PATH, "the GNOME path is taken, so the GNOME name is not served");
                }
            }
            Ok(_) => {
                let owner = block_on(gnome_owner(connection));
                log::warn!(area = "services", owner = %owner, name = GNOME_BUS_NAME, "the GNOME name is held by another owner, so this service does not serve it");
            }
            Err(error) => {
                log::warn!(area = "services", %error, name = GNOME_BUS_NAME, "cannot request the GNOME name, so this service does not serve it");
            }
        }
    }
}

/// Release the inhibits of every unique name that leaves the bus, as `owners` tells of it. `bus` is held so the subscription lives.
async fn watch_owners(bus: fdo::DBusProxy<'static>, mut owners: fdo::NameOwnerChangedStream, service: ScreenSaver) {
    let _bus = bus;
    while let Some(signal) = owners.next().await {
        let Ok(args) = signal.args() else { continue };
        if args.new_owner().is_none() {
            service.release_sender(&args.name().to_string());
        }
    }
}

/// The unique name that owns [`GNOME_BUS_NAME`], or a placeholder when the lookup fails. It only
/// names the owner in the refusal log, so a failed lookup must not stop the refusal.
async fn gnome_owner(connection: &Connection) -> String {
    let Ok(name) = BusName::try_from(GNOME_BUS_NAME) else {
        return "unknown".to_owned();
    };
    match fdo::DBusProxy::new(connection).await {
        Ok(proxy) => match proxy.get_name_owner(name).await {
            Ok(owner) => owner.to_string(),
            Err(_) => "unknown".to_owned(),
        },
        Err(_) => "unknown".to_owned(),
    }
}

/// Run a future to completion on the calling thread.
fn block_on<F: Future>(future: F) -> F::Output {
    futures_lite::future::block_on(future)
}

#[interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    /// Hold the screen awake for `application_name` until `UnInhibit`.
    async fn inhibit(
        &self,
        application_name: &str,
        reason: &str,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<u32> {
        let sender = sender_of(&header)?;
        let cookie = self.add_inhibit(&sender)?;
        log::info!(area = "services", %sender, cookie, application = application_name, reason = reason, "screensaver inhibited");
        Ok(cookie)
    }

    /// Release the inhibit `cookie`. A cookie the caller does not own is `AccessDenied`.
    async fn un_inhibit(&self, cookie: u32, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let sender = sender_of(&header)?;
        self.remove_inhibit(&sender, cookie)
    }

    /// Whether the session is locked, as the folded lock state describes it.
    async fn get_active(&self) -> fdo::Result<bool> {
        self.is_locked()
    }

    /// `true` requests a lock and answers `true` once the compositor confirms it. A refused
    /// lock is an error, so the answer is never a silent `false`. `false` is refused, since
    /// clients cannot unlock the session through this service.
    async fn set_active(&self, active: bool) -> fdo::Result<bool> {
        if !active {
            return Err(fdo::Error::NotSupported(
                "clients cannot unlock the session through the screensaver service".to_owned(),
            ));
        }
        self.request_lock()?;
        Ok(true)
    }

    /// Seconds the session has been locked through this service, or zero.
    async fn get_active_time(&self) -> fdo::Result<u32> {
        self.active_seconds()
    }

    /// Seconds since the last input event.
    async fn get_session_idle_time(&self) -> fdo::Result<u32> {
        self.idle_seconds()
    }

    /// Lock the session.
    async fn lock(&self) -> fdo::Result<()> {
        self.request_lock()
    }

    /// Not supported yet: the compositor has no method to take an activity event.
    async fn simulate_user_activity(&self) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported(
            "the compositor does not take simulated activity yet".to_owned(),
        ))
    }

    /// Emitted with the new lock state when it changes. Never emitted for a repeat of the
    /// state already announced.
    #[zbus(signal)]
    async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;
}

/// The `org.gnome.ScreenSaver` object, served at [`GNOME_PATH`] over the same state and
/// inhibit table as the freedesktop name. Each member delegates to the freedesktop
/// implementation, so the two names answer the same question the same way.
pub struct GnomeScreenSaver(ScreenSaver);

#[interface(name = "org.gnome.ScreenSaver")]
impl GnomeScreenSaver {
    /// Hold the screen awake for `application_name` until `UnInhibit`, in the same table.
    async fn inhibit(
        &self,
        application_name: &str,
        reason: &str,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<u32> {
        self.0.inhibit(application_name, reason, header).await
    }

    /// Release the inhibit `cookie`. A cookie the caller does not own is `AccessDenied`.
    async fn un_inhibit(&self, cookie: u32, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        self.0.un_inhibit(cookie, header).await
    }

    /// Whether the session is locked, as the folded lock state describes it.
    async fn get_active(&self) -> fdo::Result<bool> {
        self.0.get_active().await
    }

    /// `true` requests a lock, as on the freedesktop name. `false` is refused.
    async fn set_active(&self, active: bool) -> fdo::Result<()> {
        self.0.set_active(active).await.map(|_| ())
    }

    /// Seconds the session has been locked through this service, or zero.
    async fn get_active_time(&self) -> fdo::Result<u32> {
        self.0.get_active_time().await
    }

    /// Seconds since the last input event.
    async fn get_session_idle_time(&self) -> fdo::Result<u32> {
        self.0.get_session_idle_time().await
    }

    /// Lock the session.
    async fn lock(&self) -> fdo::Result<()> {
        self.0.lock().await
    }

    /// Emitted with the new lock state when it changes. Never emitted for a repeat of the
    /// state already announced.
    #[zbus(signal)]
    async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;
}

/// The unique name that sent the call, which is what an inhibit belongs to.
fn sender_of(header: &Header<'_>) -> fdo::Result<String> {
    header
        .sender()
        .map(|sender| sender.to_string())
        .ok_or_else(|| fdo::Error::Failed("the call has no sender".to_owned()))
}

/// The hold name the compositor records for an inhibit: `<sender>:<cookie>`, unique per
/// sender because cookies are never reused within the table.
fn holder_name(sender: &str, cookie: u32) -> String {
    format!("{sender}:{cookie}")
}

/// The compositor, reached through the services role's connection.
impl Compositor for Host {
    fn idle_ms(&self) -> Result<u64, String> {
        let snapshot = self.snapshot().map_err(|error| error.to_string())?;
        let view = snapshot
            .objects()
            .iter()
            .find(|view| view.ty() == &TypeKey::gnoblin("idle"))
            .ok_or_else(|| "the compositor publishes no idle object".to_owned())?;
        match view.property("idle_ms") {
            Some(Value::Uint(millis)) => Ok(*millis),
            _ => Err("the idle object has no idle_ms".to_owned()),
        }
    }

    fn lock_state(&self) -> Result<Option<SessionLock>, String> {
        Ok(Host::lock_state(self))
    }

    fn lock(&self) -> Result<(), String> {
        // The lock call has no answer: the lock node's `state` is it. `Locked` proves the cover; a state that
        // falls back to `not-locked` after the request, or none within the bound, is a lock that did not take.
        self.lock_session().map_err(|error| error.to_string())?;
        let deadline = Instant::now() + LOCK_CONFIRM;
        loop {
            match Host::lock_state(self) {
                Some(SessionLock::Locked) => return Ok(()),
                Some(SessionLock::NotLocked) if Instant::now() >= deadline => {
                    return Err("the compositor did not lock the session: not-locked".to_owned());
                }
                _ if Instant::now() >= deadline => {
                    return Err("the compositor did not confirm the lock in time".to_owned());
                }
                _ => std::thread::sleep(LOCK_POLL),
            }
        }
    }

    fn inhibit(&self, holder: &str) -> Result<(), String> {
        call_idle(self, "inhibit", holder)
    }

    fn uninhibit(&self, holder: &str) -> Result<(), String> {
        call_idle(self, "uninhibit", holder)
    }

    fn relay_sleep(&self, starting: bool) -> Result<OperationId, String> {
        let session = self
            .session_object()
            .ok_or_else(|| "the compositor publishes no session object".to_owned())?;
        let mut arguments = Fields::new();
        arguments.insert("starting".to_owned(), Value::Bool(starting));
        self.call(session, "relay_sleep", &arguments)
            .map_err(|error| error.to_string())
    }

    fn relay_lock(&self, locking: bool) -> Result<(), String> {
        let session = self
            .session_object()
            .ok_or_else(|| "the compositor publishes no session object".to_owned())?;
        let mut arguments = Fields::new();
        arguments.insert("locking".to_owned(), Value::Bool(locking));
        match self.call_operation_with(session, "relay_lock", &arguments) {
            Ok(OperationOutcome::Done) => Ok(()),
            Ok(OperationOutcome::Failed(code)) => Err(format!("the compositor refused relay_lock: {}", code.as_str())),
            Ok(OperationOutcome::Value(_)) => Err("the compositor answered relay_lock with a value".to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Call `method` on the compositor's idle object with the hold name `holder`.
fn call_idle(host: &Host, method: &str, holder: &str) -> Result<(), String> {
    let snapshot = host.snapshot().map_err(|error| error.to_string())?;
    let view = snapshot
        .objects()
        .iter()
        .find(|view| view.ty() == &TypeKey::gnoblin("idle"))
        .ok_or_else(|| "the compositor publishes no idle object".to_owned())?;
    let mut arguments = Fields::new();
    arguments.insert("holder".to_owned(), Value::Text(holder.to_owned()));
    match host.call_operation_with(view.id(), method, &arguments) {
        Ok(gnoblin_model::OperationOutcome::Done) => Ok(()),
        Ok(gnoblin_model::OperationOutcome::Failed(code)) => {
            Err(format!("the compositor refused {method}: {}", code.as_str()))
        }
        Ok(gnoblin_model::OperationOutcome::Value(_)) => Err(format!("the compositor answered {method} with a value")),
        Err(error) => Err(error.to_string()),
    }
}

/// Start the screensaver service: the logind watch always, so plugins hear the machine sleep whether or not the
/// ScreenSaver names are served, and the names on the session bus when there is one and they can be served. The connection
/// is `None`, and the reason logged, when the names are not served.
pub fn start(host: &Host) -> (ScreenSaver, Option<Connection>) {
    // The lock node is attached before the service reads it, so `GetActive` starts from the real state and
    // `ActiveChanged` follows every change. Without one the service fails closed: `GetActive` is an error.
    if let Err(error) = host.watch_lock() {
        log::warn!(area = "services", %error, "the screensaver service cannot attach to the lock node");
    }
    let service = ScreenSaver::new(Box::new(host.clone()));
    watch_logind(&service);
    let connection = match service.register(Builder::session()) {
        Ok(connection) => connection,
        Err(error @ (zbus::Error::Address(_) | zbus::Error::InputOutput(_))) => {
            log::info!(area = "services", %error, "no session bus, so the ScreenSaver names are not served");
            return (service, None);
        }
        Err(error) => {
            log::warn!(area = "services", %error, "the screensaver service could not be served");
            return (service, None);
        }
    };
    (service, Some(connection))
}

/// Follow logind on the system bus, so plugins hear what it says and a sleep waits for them. The service serves without it
/// when there is no system bus, or no logind on it, and the watch keeps trying.
fn watch_logind(service: &ScreenSaver) {
    if let Err(error) = logind::watch(service, || block_on(Connection::system())) {
        log::warn!(area = "services", %error, "logind is not watched, so plugins do not hear the machine sleep");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        idle: Result<u64, String>,
        /// What the lock node reads as when the service starts.
        lock_at_start: Result<Option<SessionLock>, String>,
        /// What the compositor answers a lock with: `Ok` once it has confirmed the lock.
        lock: Result<(), String>,
        locks: Mutex<u32>,
        /// The holder names currently set in the fake compositor.
        holds: Mutex<Vec<String>>,
        /// Whether the fake refuses every new hold, as a compositor at its cap would.
        refuse_inhibit: bool,
    }

    impl Compositor for Arc<Fake> {
        fn idle_ms(&self) -> Result<u64, String> {
            self.idle.clone()
        }
        fn lock_state(&self) -> Result<Option<SessionLock>, String> {
            self.lock_at_start.clone()
        }
        fn lock(&self) -> Result<(), String> {
            *self.locks.lock().unwrap() += 1;
            self.lock.clone()
        }
        fn inhibit(&self, holder: &str) -> Result<(), String> {
            if self.refuse_inhibit {
                return Err("too-many-inhibitors".to_owned());
            }
            self.holds.lock().unwrap().push(holder.to_owned());
            Ok(())
        }
        fn uninhibit(&self, holder: &str) -> Result<(), String> {
            self.holds.lock().unwrap().retain(|held| held != holder);
            Ok(())
        }
        fn relay_sleep(&self, _starting: bool) -> Result<OperationId, String> {
            Err("no logind in these tests".to_owned())
        }
        fn relay_lock(&self, _locking: bool) -> Result<(), String> {
            Err("no logind in these tests".to_owned())
        }
    }

    fn served_with(
        idle: Result<u64, String>,
        lock_at_start: Result<Option<SessionLock>, String>,
        lock: Result<(), String>,
        refuse_inhibit: bool,
    ) -> (Arc<Fake>, ScreenSaver) {
        let fake = Arc::new(Fake {
            idle,
            lock_at_start,
            lock,
            locks: Mutex::new(0),
            holds: Mutex::new(Vec::new()),
            refuse_inhibit,
        });
        (fake.clone(), ScreenSaver::new(Box::new(fake)))
    }

    /// A service whose lock node starts `not-locked`.
    fn fake(idle: Result<u64, String>) -> (Arc<Fake>, ScreenSaver) {
        served_with(idle, Ok(Some(SessionLock::NotLocked)), Ok(()), false)
    }

    #[test]
    fn an_unknown_or_foreign_cookie_is_refused() {
        // The failure mode: a client releases a cookie it does not own, and the release
        // silently succeeds, dropping the owner's hold from under it.
        let (fake, service) = fake(Ok(0));
        let cookie = service.add_inhibit(":1.5").unwrap();
        assert!(matches!(
            service.remove_inhibit(":1.5", cookie + 100),
            Err(fdo::Error::AccessDenied(_))
        ));
        assert!(matches!(
            service.remove_inhibit(":1.9", cookie),
            Err(fdo::Error::AccessDenied(_))
        ));
        assert_eq!(service.inhibitors().table.len(), 1, "a refused release changes nothing");
        assert_eq!(
            fake.holds.lock().unwrap().len(),
            1,
            "the compositor keeps the owner's hold"
        );
        service.remove_inhibit(":1.5", cookie).unwrap();
        assert!(
            matches!(service.remove_inhibit(":1.5", cookie), Err(fdo::Error::AccessDenied(_))),
            "a released cookie is unknown"
        );
    }

    #[test]
    fn a_departed_sender_releases_its_inhibits() {
        let (_, service) = fake(Ok(0));
        service.add_inhibit(":1.5").unwrap();
        let kept = service.add_inhibit(":1.6").unwrap();
        service.release_sender(":1.5");
        let table = &service.inhibitors().table;
        assert_eq!(table.len(), 1);
        assert!(table.contains_key(&kept));
    }

    #[test]
    fn the_65th_inhibit_from_one_sender_is_refused() {
        let (_, service) = fake(Ok(0));
        for _ in 0..MAX_INHIBITS_PER_SENDER {
            service.add_inhibit(":1.5").unwrap();
        }
        let refused = service.add_inhibit(":1.5");
        assert!(matches!(refused, Err(fdo::Error::LimitsExceeded(_))));
        assert!(service.add_inhibit(":1.6").is_ok());
    }

    #[test]
    fn lock_calls_the_compositor_once() {
        let (fake, service) = fake(Ok(0));
        service.request_lock().unwrap();
        assert_eq!(*fake.locks.lock().unwrap(), 1);
    }

    #[test]
    fn a_lock_the_compositor_does_not_confirm_is_an_error() {
        let (fake, service) = served_with(
            Ok(0),
            Ok(Some(SessionLock::NotLocked)),
            Err("the compositor did not lock the session: not-locked".to_owned()),
            false,
        );
        assert!(matches!(service.request_lock(), Err(fdo::Error::Failed(_))));
        assert_eq!(*fake.locks.lock().unwrap(), 1);
        assert!(
            service.inner.locked_since.lock().unwrap().is_none(),
            "an unconfirmed lock starts no clock"
        );
    }

    #[test]
    fn a_confirmed_lock_starts_the_clock() {
        let (_, service) = fake(Ok(0));
        service.request_lock().unwrap();
        assert!(service.inner.locked_since.lock().unwrap().is_some());
    }

    #[test]
    fn set_active_true_requests_a_lock() {
        // The failure mode: `SetActive` always answered `false`, so a caller could not
        // tell the lock was requested. A confirmed lock answers `true`.
        let (fake, service) = fake(Ok(0));
        assert!(matches!(block_on(service.set_active(true)), Ok(true)));
        assert_eq!(*fake.locks.lock().unwrap(), 1);
    }

    #[test]
    fn a_refused_set_active_lock_is_an_error() {
        let (fake, service) = served_with(
            Ok(0),
            Ok(Some(SessionLock::NotLocked)),
            Err("the compositor did not lock the session: not-locked".to_owned()),
            false,
        );
        assert!(matches!(block_on(service.set_active(true)), Err(fdo::Error::Failed(_))));
        assert_eq!(*fake.locks.lock().unwrap(), 1);
        assert!(service.inner.locked_since.lock().unwrap().is_none());
    }

    #[test]
    fn set_active_false_is_not_supported() {
        let (fake, service) = fake(Ok(0));
        assert!(matches!(
            block_on(service.set_active(false)),
            Err(fdo::Error::NotSupported(_))
        ));
        assert_eq!(
            *fake.locks.lock().unwrap(),
            0,
            "a refused unlock reaches no compositor method"
        );
    }

    #[test]
    fn a_missing_idle_object_fails_closed() {
        let (_, service) = fake(Err("the compositor publishes no idle object".to_owned()));
        assert!(service.idle_seconds().is_err());
    }

    #[test]
    fn a_departed_sender_releases_its_holds_in_the_compositor() {
        let (fake, service) = fake(Ok(0));
        let cookie = service.add_inhibit(":1.5").unwrap();
        assert_eq!(*fake.holds.lock().unwrap(), vec![format!(":1.5:{cookie}")]);
        service.release_sender(":1.5");
        assert!(fake.holds.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refused_inhibit_leaves_no_entry() {
        let (fake, service) = served_with(Ok(0), Ok(Some(SessionLock::NotLocked)), Ok(()), true);
        assert!(service.add_inhibit(":1.5").is_err());
        assert!(service.inhibitors().cookies_of(":1.5").is_empty());
        assert!(fake.holds.lock().unwrap().is_empty());
    }

    #[test]
    fn a_lock_change_is_emitted_once() {
        // The failure mode: `ActiveChanged` was declared and never emitted, so a locker
        // that waited for it never saw the session lock.
        let (_, service) = fake(Ok(0));
        assert_eq!(
            service.observe(SessionLock::Pending),
            Some(true),
            "a pending lock already hides the desktop"
        );
        assert_eq!(
            service.observe(SessionLock::Locked),
            None,
            "pending to locked is not a change of `active`"
        );
        assert_eq!(service.observe(SessionLock::Locked), None, "a repeat emits nothing");
        assert_eq!(service.observe(SessionLock::NotLocked), Some(false));
    }

    #[test]
    fn the_state_read_at_start_is_not_announced() {
        let (_, service) = fake(Ok(0));
        assert_eq!(service.observe(SessionLock::NotLocked), None);
    }

    #[test]
    fn get_active_answers_the_folded_lock_state() {
        let (_, service) = fake(Ok(0));
        assert!(matches!(block_on(service.get_active()), Ok(false)));
        service.observe(SessionLock::Locked);
        assert!(matches!(block_on(service.get_active()), Ok(true)));
    }

    #[test]
    fn a_missing_lock_node_fails_closed() {
        let (_, service) = served_with(Ok(0), Ok(None), Ok(()), false);
        assert!(matches!(block_on(service.get_active()), Err(fdo::Error::Failed(_))));
    }

    #[test]
    fn an_unreadable_lock_node_at_start_fails_closed() {
        let (_, service) = served_with(Ok(0), Err("the tree has no lock node".to_owned()), Ok(()), false);
        assert!(matches!(block_on(service.get_active()), Err(fdo::Error::Failed(_))));
    }
}
