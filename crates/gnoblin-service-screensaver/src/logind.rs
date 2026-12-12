//! The logind side of the screensaver service: the sleep delay inhibitor, and what logind says to this session, relayed to
//! plugins.
//!
//! The service keeps the mechanism and decides nothing about locking. Whether the session locks before the machine sleeps,
//! or when `loginctl lock-session` asks, is a plugin's choice (the bundled `idle` plugin's `lock-before-sleep` and
//! `lock-on-request`). This module relays, as signals of the compositor's `session` object:
//!
//! - `PrepareForSleep(true)` and `(false)`: `before_sleep` and `after_sleep`;
//! - the `Lock` and `Unlock` of the session logind reports for this process: `lock_requested` and `unlock_requested`. A
//!   request aimed at another session on the seat is not relayed.
//!
//! # The sleep inhibitor
//!
//! logind waits for every delay inhibitor before it suspends, for at most its `InhibitDelayMaxSec`. The service holds one
//! for `sleep` at all times but during a sleep. On `PrepareForSleep(true)` it relays the sleep and releases the inhibitor
//! when the first of these happens:
//!
//! - the compositor says the session may sleep: no plugin's sleep delay stands, and no lock is going up (a lock that is
//!   going up is waited for until every output presented the cover, `ext-session-lock-v1`'s `locked`). With no plugin that
//!   wants anything before sleep that is at once, so the machine is not held for nothing;
//! - logind's delay is about to run out ([`MARGIN`] before it): a plugin that hangs, or a cover that is never presented (no
//!   outputs, a hung renderer), holds the sleep no longer than logind allows anyway. That is logged, and the machine then
//!   sleeps unlocked: logind allows no longer;
//! - the compositor refused the relay: nothing can answer it, so the sleep goes ahead at once.
//!
//! On `PrepareForSleep(false)` it takes a new inhibitor, once, for the next sleep, and then relays the resume, so a plugin
//! that delays the next sleep does so while the inhibitor is held.
//!
//! # A logind that restarts, a bus that drops
//!
//! The watch follows logind's name on the system bus. When the owner changes (logind restarted), the connection ends, or
//! logind refuses the inhibitor after a resume, the watch is started again on a new connection: a new session lookup, new
//! subscriptions and a new inhibitor. A start that fails is tried again after [`RETRY_FIRST`], doubling to [`RETRY_MAX`]. A
//! watch that ends between a sleep and its resume relays the resume it can no longer hear: the code that notices runs, so the
//! machine is awake.

use std::pin::Pin;
use std::time::{Duration, Instant};

use futures_lite::{Stream, StreamExt};
use zbus::{Connection, OwnedFd, OwnedObjectPath, Proxy, fdo};

use crate::{ScreenSaver, block_on, log};

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
/// The reason logind shows for the delay, in its own list of inhibitors.
const WHY: &str = "Letting plugins lock the session before the machine sleeps";
/// logind's own `InhibitDelayMaxSec` default, for a manager whose `InhibitDelayMaxUSec` cannot be read.
const DEFAULT_DELAY: Duration = Duration::from_secs(5);
/// How long before logind's delay runs out the inhibitor is released when the session is not ready by then.
pub const MARGIN: Duration = Duration::from_millis(250);
/// The first wait before a watch that could not start is tried again.
pub const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest wait between two tries.
pub const RETRY_MAX: Duration = Duration::from_secs(30);

/// One thing logind said.
enum Event {
    /// `PrepareForSleep`, with its argument, or `None` when it carried no boolean.
    Sleep(Option<bool>),
    /// The session's `Lock` (`true`) or `Unlock` (`false`).
    Lock(bool),
    /// logind's name changed owner: it restarted, or it left.
    LogindChanged,
}

/// One start of the watch: the connection, logind's manager, what it says, and the inhibitor.
struct Watch {
    manager: Proxy<'static>,
    events: Pin<Box<dyn Stream<Item = Event> + Send>>,
    /// The delay inhibitor, or `None` while it is released.
    inhibitor: Option<OwnedFd>,
    /// logind's `InhibitDelayMaxSec`.
    delay: Duration,
    /// A sleep was relayed and its resume was not.
    asleep: bool,
}

/// Watch logind for this process's session, relaying what it says through `service`. The first start is made before this
/// returns, so when logind is there the sleep inhibitor is held already; the watch then runs on a thread of its own, and
/// starts again on a connection `connect` makes whenever logind restarts or the connection ends.
///
/// # Errors
///
/// The thread could not be started.
pub fn watch(
    service: &ScreenSaver,
    mut connect: impl FnMut() -> zbus::Result<Connection> + Send + 'static,
) -> std::io::Result<()> {
    let first = match start(&mut connect) {
        Ok(watch) => Some(watch),
        Err(error) => {
            log::info!(area = "services", %error, "logind is not reachable yet, so nothing is relayed until it is");
            None
        }
    };
    let service = service.clone();
    std::thread::Builder::new()
        .name("screensaver-logind".to_owned())
        .spawn(move || run(&service, connect, first))
        .map(drop)
}

/// Serve the watch, and start it again whenever it ends. Runs for the life of the process.
fn run(service: &ScreenSaver, mut connect: impl FnMut() -> zbus::Result<Connection>, first: Option<Watch>) {
    let mut next = first;
    let mut retry = RETRY_FIRST;
    loop {
        let watch = match next.take() {
            Some(watch) => watch,
            None => match start(&mut connect) {
                Ok(watch) => {
                    log::info!(area = "services", "logind is watched again, with a new sleep inhibitor");
                    retry = RETRY_FIRST;
                    watch
                }
                Err(error) => {
                    log::debug!(area = "services", %error, retry_ms = retry.as_millis(), "logind is not reachable");
                    std::thread::sleep(retry);
                    retry = (retry * 2).min(RETRY_MAX);
                    continue;
                }
            },
        };
        let why = block_on(watch.serve(service));
        log::info!(area = "services", why, "the logind watch ended, so it starts again");
    }
}

/// Connect, find this process's session, subscribe to what logind says and take the inhibitor. The subscriptions are made
/// before the inhibitor is taken, so nothing logind sends once a sleep can wait for us is missed.
fn start(connect: &mut impl FnMut() -> zbus::Result<Connection>) -> zbus::Result<Watch> {
    let system = connect()?;
    block_on(async {
        let manager = Proxy::new(&system, LOGIND, MANAGER_PATH, MANAGER).await?;
        let session_path: OwnedObjectPath = manager.call("GetSessionByPID", &std::process::id()).await?;
        let session = Proxy::new(&system, LOGIND, session_path.to_string(), SESSION).await?;
        let owners = fdo::DBusProxy::new(&system)
            .await?
            .receive_name_owner_changed_with_args(&[(0, LOGIND)])
            .await?
            .map(|_| Event::LogindChanged);
        let sleeps = manager
            .receive_signal("PrepareForSleep")
            .await?
            .map(|message| Event::Sleep(message.body().deserialize::<bool>().ok()));
        let locks = session.receive_signal("Lock").await?.map(|_| Event::Lock(true));
        let unlocks = session.receive_signal("Unlock").await?.map(|_| Event::Lock(false));
        let delay = match manager.get_property::<u64>("InhibitDelayMaxUSec").await {
            Ok(micros) => Duration::from_micros(micros),
            Err(error) => {
                log::warn!(area = "services", %error, default_ms = DEFAULT_DELAY.as_millis(),
                    "logind's InhibitDelayMaxUSec cannot be read, so its default is assumed"
                );
                DEFAULT_DELAY
            }
        };
        let inhibitor = take_inhibitor(&manager).await?;
        Ok(Watch {
            manager,
            events: Box::pin(sleeps.or(locks).or(unlocks).or(owners)),
            inhibitor: Some(inhibitor),
            delay,
            asleep: false,
        })
    })
}

/// Take a delay inhibitor for `sleep`. logind ends the inhibit when the descriptor is closed, so dropping it releases the
/// delay.
async fn take_inhibitor(manager: &Proxy<'_>) -> zbus::Result<OwnedFd> {
    manager.call("Inhibit", &("sleep", "Gnoblin", WHY, "delay")).await
}

impl Watch {
    /// Relay what logind says until its name changes owner, the connection ends, or the inhibitor cannot be taken again, and
    /// say which. A watch that ends between a sleep and its resume relays the resume itself: this code runs, so the machine is
    /// awake, and logind's own resume went to a connection that is gone. Plugins then take their delays for the next sleep.
    async fn serve(mut self, service: &ScreenSaver) -> &'static str {
        let why = self.relay(service).await;
        if self.asleep {
            log::info!(
                area = "services",
                why,
                "the logind watch ended between a sleep and its resume, so the resume is relayed now"
            );
            if let Err(error) = service.resumed() {
                log::warn!(area = "services", %error, "the resume could not be relayed to plugins");
            }
        }
        why
    }

    /// Relay each thing logind says, in the order it arrives, until the watch must start again.
    async fn relay(&mut self, service: &ScreenSaver) -> &'static str {
        while let Some(event) = self.events.next().await {
            match event {
                Event::Sleep(Some(true)) => self.before_sleep(service),
                Event::Sleep(Some(false)) => {
                    if let Some(why) = self.after_sleep(service).await {
                        return why;
                    }
                }
                Event::Sleep(None) => {
                    log::warn!(area = "services", "a PrepareForSleep signal did not carry a boolean");
                }
                Event::Lock(locking) => {
                    if let Err(error) = service.relay_lock(locking) {
                        log::warn!(area = "services", %error, locking, "logind's lock request could not be relayed to plugins");
                    }
                }
                Event::LogindChanged => return "logind's name changed owner",
            }
        }
        "the system bus connection ended"
    }

    /// Relay the sleep and hold the inhibitor until the session may sleep, or until logind's delay is about to run out.
    ///
    /// The thread waits here, and what logind says meanwhile waits in the subscriptions' queues: nothing is dropped, and each
    /// kind keeps its order. A `Lock` that arrives during the wait is relayed after it, when a lock for the sleep is already
    /// going up or done; a change of logind's owner is acted on after it, when the inhibitor it would end is released anyway.
    /// The wait is at most logind's own delay, so nothing waits longer than logind holds the sleep.
    fn before_sleep(&mut self, service: &ScreenSaver) {
        let wait = if self.delay > MARGIN * 2 {
            self.delay - MARGIN
        } else {
            self.delay / 2
        };
        match service.prepare_for_sleep(Instant::now() + wait) {
            Ok(true) => self.asleep = true,
            Ok(false) => {
                self.asleep = true;
                log::warn!(
                    area = "services",
                    wait_ms = wait.as_millis(),
                    "the session was not ready to sleep before logind's delay ran out (a lock whose cover was never shown \
                     on every output, or a plugin that did not release its sleep delay), so the machine sleeps as it is"
                );
            }
            Err(error) => {
                log::warn!(area = "services", %error, "the sleep could not be relayed to plugins, so the machine sleeps as it is");
            }
        }
        self.inhibitor.take();
    }

    /// Take the inhibitor again for the next sleep, once, then relay the resume. An inhibitor logind refuses ends the watch,
    /// which starts again and takes one then, tried again with the watch's back-off while logind keeps refusing.
    async fn after_sleep(&mut self, service: &ScreenSaver) -> Option<&'static str> {
        let mut refused = false;
        if self.inhibitor.is_none() {
            match take_inhibitor(&self.manager).await {
                Ok(inhibitor) => self.inhibitor = Some(inhibitor),
                Err(error) => {
                    log::warn!(area = "services", %error, "the sleep inhibitor could not be taken again after resume");
                    refused = true;
                }
            }
        }
        self.asleep = false;
        if let Err(error) = service.resumed() {
            log::warn!(area = "services", %error, "the resume could not be relayed to plugins");
        }
        refused.then_some("the sleep inhibitor could not be taken again after resume")
    }
}
