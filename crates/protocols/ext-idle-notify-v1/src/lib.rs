//! XML protocol `ext_idle_notify_v1` (`<protocol name="ext_idle_notify_v1">`); interfaces served: `ext_idle_notifier_v1`.
//!
//! `ext_idle_notifier_v1`: a client is told when the session goes idle and when it
//! comes back.
//!
//! ## Why this is not Smithay's implementation
//!
//! Smithay's `IdleNotifierState` arms a callback timer per notification in the event
//! loop. That makes idle a property of wall time, and a test then has to sleep to see
//! it — which is both slow and, on a loaded machine, flaky. Idle here is a property of
//! the session's **tick counter**: `gnoblin-input`'s [`Activity`] records when the last
//! input happened, and a notification fires when the session has been idle for its
//! timeout *in ticks the caller advanced*. The loop advances one tick per elapsed
//! millisecond and a test advances ticks of its own, so the same code serves both and
//! neither depends on how long a machine takes to schedule a thread.
//!
//! ## Inhibition
//!
//! `zwp_idle_inhibit_manager_v1` is the other half: while any client holds an inhibitor
//! on a live surface, nothing is idle, and every notification that was idled is resumed
//! at once. It is implemented in `gnoblin-wayland-zwp-idle-inhibit-v1`; the read side is
//! here, because the answer is "is this session idle" and there is one place that
//! decides it.
//!
//! # Failure modes
//!
//! 1. **An idle notification never fires.** A session with no input is idle from its
//!    start, so a notification whose timeout has passed in ticks is sent `idled` on the
//!    first advance and not again: `idle_notify_fires_after_its_timeout` in
//!    `tests/protocols.rs`.
//! 2. **An idle session never resumes.** Input records activity and every idled
//!    notification is sent `resumed` in the same turn, so a screen blanker cannot stay
//!    blank while the user types: `input_resumes_an_idled_notification`.
//! 3. **An inhibitor leaks past its client.** An inhibitor is a surface, and a surface
//!    that has been destroyed no longer inhibits; the check prunes dead surfaces rather
//!    than trusting a `destroy` request that a killed client never sends:
//!    `an_idle_inhibitor_suppresses_idle_and_never_leaks`.
//! 4. **A notification outlives its client.** The object's `destroyed` hook removes the
//!    record, and a record whose object is gone is skipped, so a dead client's
//!    notification cannot be sent to a recycled object id.
//! 5. **A named hold outlives the connection that made it.** A holder belongs to the IPC
//!    connection that recorded it, and the compositor releases a connection's holders when it
//!    ends, so a plugin that is killed without giving its holds back cannot keep the display
//!    awake for ever: `a_connection_that_closes_gives_back_only_its_own_holds` in
//!    `gnoblin-compositor`'s `tests/idle.rs`.

use std::sync::Arc;

use smithay::reexports::wayland_protocols::ext::idle_notify::v1::server::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::{self, ExtIdleNotifierV1},
};
use smithay::reexports::wayland_server::backend::{ClientId as ClientKey, GlobalId};
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use gnoblin_input::Activity;
use gnoblin_types::{ClientId, Tick};

use gnoblin_wayland_api::access::{Access, ClientRole};
use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};

gnoblin_log::logger!(log = "wayland");

/// One `ext_idle_notification_v1` a client created.
#[derive(Debug)]
struct ExtIdleNotifyV1Notification {
    /// The protocol object.
    resource: ExtIdleNotificationV1,
    /// How long the session must be idle before `idled`, in milliseconds.
    timeout: u64,
    /// Whether `idled` has been sent and not yet answered with `resumed`.
    idled: bool,
}

/// The most named idle holders the session keeps at once, counted across every connection.
/// A holder is one ScreenSaver inhibit or one script hold, so this bounds what the
/// callers can pile up. It is not a per-connection share: the services role carries every
/// D-Bus caller's inhibit over one connection and must not be capped below the session.
pub const IDLE_HOLDER_CAP: usize = 256;

/// The granularity of the idle time the observation snapshot carries, in milliseconds: it is published when the idle
/// time reaches another whole second.
pub const IDLE_PUBLISH_MS: u64 = 1000;

/// The idle notifications and inhibitors the session holds.
#[derive(Default, Debug)]
pub struct ExtIdleNotifyV1Tables {
    /// The notifications, in creation order.
    notifications: Vec<ExtIdleNotifyV1Notification>,
    /// The surfaces whose clients asked that the session never idle.
    inhibits: Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    /// The named holders the session's own clients (the ScreenSaver bridge, a plugin's
    /// script) asked to keep it awake, each with the IPC connection that holds it. A holder
    /// is an opaque name scoped to its connection: two connections that use one name hold
    /// twice, and a connection releases only its own. Adding a held pair again changes
    /// nothing.
    holders: std::collections::BTreeSet<(ClientId, String)>,
    /// The idle state last published to the observation snapshot: idle seconds and the
    /// inhibitor count. The snapshot is republished when either moves, not on every turn.
    published: Option<(u64, usize)>,
}

impl ExtIdleNotifyV1Tables {
    /// How many notifications are held, for a test or a diagnostics reader.
    pub fn notifications(&self) -> usize {
        self.notifications.len()
    }
}

/// User data of an `ext_idle_notifier_v1` object.
///
/// It carries the access roster, which is the only thing that tells a sandboxed
/// connection from an ordinary one: the roster's entry is written when the connection is
/// accepted, so the filter never has to ask the backend about the client it is filtering.
#[derive(Debug)]
pub struct ExtIdleNotifyV1NotifierUserData {
    /// The session's roster of connections.
    access: Arc<Access>,
}

/// User data of an `ext_idle_notification_v1` object.
///
/// The record itself lives in [`State`]'s tables, keyed by the object: the user data only
/// has to exist so the object has an owner and the `destroyed` hook can find it.
#[derive(Debug)]
pub struct ExtIdleNotifyV1NotificationUserData;

impl<D> GlobalDispatch2<ExtIdleNotifierV1, D> for ExtIdleNotifyV1NotifierUserData
where
    D: Dispatch<ExtIdleNotifierV1, ExtIdleNotifyV1NotifierUserData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtIdleNotifierV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(
            resource,
            ExtIdleNotifyV1NotifierUserData {
                access: Arc::clone(&self.access),
            },
        );
    }

    fn can_view(&self, client: &Client) -> bool {
        // Idle state is session-wide information about the user, so a sandboxed client
        // is not told when the session is idle or in use. Idle notification is not a
        // privileged global — any application may ask — so the question is "is this
        // connection a sandbox", not "did it earn the global".
        self.access.role(&client.id()) != ClientRole::Sandboxed
    }
}

impl<D> Dispatch2<ExtIdleNotifierV1, D> for ExtIdleNotifyV1NotifierUserData
where
    D: Host + Dispatch<ExtIdleNotificationV1, ExtIdleNotifyV1NotificationUserData> + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _resource: &ExtIdleNotifierV1,
        request: ext_idle_notifier_v1::Request,
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_idle_notifier_v1::Request::GetIdleNotification {
                id,
                seat: _seat,
                timeout,
            } => {
                let notification: ExtIdleNotificationV1 = data_init.init(id, ExtIdleNotifyV1NotificationUserData);
                state.add_idle_notification(notification, u64::from(timeout));
            }
            ext_idle_notifier_v1::Request::Destroy => {}
            _ => unreachable!("ext_idle_notifier_v1 has two requests"),
        }
    }
}

impl<D: Host> Dispatch2<ExtIdleNotificationV1, D> for ExtIdleNotifyV1NotificationUserData {
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _resource: &ExtIdleNotificationV1,
        request: ext_idle_notification_v1::Request,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_idle_notification_v1::Request::Destroy => {}
            _ => unreachable!("ext_idle_notification_v1 has one request"),
        }
    }

    fn destroyed(&self, state: &mut D, client: ClientKey, resource: &ExtIdleNotificationV1) {
        log::debug!(area = "idle", ?client, instance = ?resource.id(), "a notification is gone");
        state.forget_idle_notification(resource);
    }
}

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "ext-idle-notify-v1",
    interfaces: &[ServedInterface::new("ext_idle_notifier_v1", 2)],
    privilege: Privilege::Unsandboxed,
};

/// What the protocol needs of the compositor: the session clock, the last input, and the place the snapshot is
/// republished from.
pub trait Host {
    /// The notifications, inhibitors and holders the session keeps.
    fn idle_tables(&mut self) -> &mut ExtIdleNotifyV1Tables;

    /// The session clock, in milliseconds.
    fn idle_clock(&self) -> Tick;

    /// The input activity the session has seen.
    fn idle_activity(&self) -> Activity;

    /// Republishes the observation snapshot.
    fn publish(&mut self);
}

/// Creates the `ext_idle_notifier_v1` global.
pub fn register<D>(registrar: &Registrar<'_>) -> GlobalId
where
    D: GlobalDispatch<ExtIdleNotifierV1, ExtIdleNotifyV1NotifierUserData> + 'static,
{
    registrar.display().create_global::<D, ExtIdleNotifierV1, _>(
        2,
        ExtIdleNotifyV1NotifierUserData {
            access: Arc::clone(registrar.access()),
        },
    )
}

/// The session's idle state, read and answered through the host.
pub trait IdleNotifyExt: Host {
    /// Records a notification a client created and answers it at once if the session is
    /// already idle.
    fn add_idle_notification(&mut self, resource: ExtIdleNotificationV1, timeout: u64) {
        log::debug!(area = "idle", instance = ?resource.id(), timeout, "a client asked to be told");
        self.idle_tables().notifications.push(ExtIdleNotifyV1Notification {
            resource,
            timeout,
            idled: false,
        });
        self.refresh_idle();
    }

    /// Forgets a notification whose object is gone.
    fn forget_idle_notification(&mut self, resource: &ExtIdleNotificationV1) {
        self.idle_tables()
            .notifications
            .retain(|notification| notification.resource != *resource);
    }

    /// Whether any client's inhibitor currently suppresses idle.
    ///
    /// An inhibitor whose surface has gone is pruned here rather than trusted: a client
    /// that is killed sends no `destroy`, and an inhibitor that outlives its client
    /// would keep the session awake for ever.
    #[must_use]
    fn idle_inhibited(&mut self) -> bool {
        self.idle_inhibitors() > 0
    }

    /// How many inhibitors currently hold idle off: inhibiting surfaces and named holders.
    #[must_use]
    fn idle_inhibitors(&mut self) -> usize {
        self.idle_tables().inhibits.retain(|surface| surface.is_alive());
        self.idle_tables().inhibits.len() + self.idle_tables().holders.len()
    }

    /// Adds (`held` true) or removes the named idle holder of one IPC connection. Adding a
    /// name the connection already holds and removing one it does not hold change nothing.
    /// `Ok` carries whether the set changed; `Err` refuses a new hold once
    /// [`IDLE_HOLDER_CAP`] holders are held.
    fn idle_hold(&mut self, client: ClientId, holder: String, held: bool) -> Result<bool, String> {
        let key = (client, holder);
        let changed = if held {
            if !self.idle_tables().holders.contains(&key) && self.idle_tables().holders.len() >= IDLE_HOLDER_CAP {
                return Err(format!("at most {IDLE_HOLDER_CAP} idle inhibitors may be held at once"));
            }
            self.idle_tables().holders.insert(key)
        } else {
            self.idle_tables().holders.remove(&key)
        };
        if changed {
            self.refresh_idle();
        }
        Ok(changed)
    }

    /// Releases every named hold of one IPC connection that has ended, so a connection that
    /// went away without giving its holds back does not keep the session awake. Surface
    /// inhibitors are the Wayland client's and are not touched.
    fn release_idle_holds_of(&mut self, client: ClientId) {
        let before = self.idle_tables().holders.len();
        self.idle_tables().holders.retain(|(holder, _)| *holder != client);
        if self.idle_tables().holders.len() != before {
            self.refresh_idle();
        }
    }

    /// Records or drops one inhibitor.
    fn set_idle_inhibited(
        &mut self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        inhibited: bool,
    ) {
        self.idle_tables().inhibits.retain(|held| held != surface);
        if inhibited {
            self.idle_tables().inhibits.push(surface.clone());
        }
        self.refresh_idle();
    }

    /// Sends `idled` and `resumed` for every notification the current idle state
    /// changes.
    fn refresh_idle(&mut self) {
        let inhibited = self.idle_inhibited();
        let now = self.idle_clock();
        let activity: Activity = self.idle_activity();
        let mut dead: Vec<ExtIdleNotificationV1> = Vec::new();
        let mut changes: Vec<(ExtIdleNotificationV1, bool)> = Vec::new();
        for notification in &mut self.idle_tables().notifications {
            if !notification.resource.is_alive() {
                dead.push(notification.resource.clone());
                continue;
            }
            let idle = !inhibited && activity.is_idle(now, notification.timeout);
            if idle != notification.idled {
                notification.idled = idle;
                changes.push((notification.resource.clone(), idle));
            }
        }
        for resource in dead {
            self.idle_tables()
                .notifications
                .retain(|notification| notification.resource != resource);
        }
        for (resource, idle) in changes {
            if idle {
                log::debug!(area = "idle", instance = ?resource.id(), "the session is idle");
                resource.idled();
            } else {
                log::debug!(area = "idle", instance = ?resource.id(), "the session resumed");
                resource.resumed();
            }
        }
        // The observation snapshot reports idle time and the inhibitor count, so it is
        // republished when either changes. Idle time moves every tick, so it is keyed to
        // whole seconds: a reader sees the count move each second, not every turn.
        let key = (
            self.idle_activity().idle_ticks(self.idle_clock()) / IDLE_PUBLISH_MS,
            self.idle_inhibitors(),
        );
        if self.idle_tables().published != Some(key) {
            self.idle_tables().published = Some(key);
            self.publish();
        }
    }

    /// How many milliseconds of session time until the idle state next changes with no input and no hold behind it, which
    /// is how long the loop may sleep when nothing else needs it.
    ///
    /// Two things change by time alone: a notification whose timeout runs out (when no inhibitor holds the session
    /// awake), and the whole-second idle count the observation snapshot carries ([`IDLE_PUBLISH_MS`]), which moves at
    /// every second of idle time and is what an idle watch of a plugin or of a D-Bus caller reads. Input, a hold given or
    /// taken back and a notification created each end the wait themselves: they refresh the state in the call that makes
    /// them. The answer is at least one, so a caller that sleeps for it never spins.
    #[must_use]
    fn next_idle_change(&mut self) -> u64 {
        let inhibited = self.idle_inhibited();
        let idle_for = self.idle_activity().idle_ticks(self.idle_clock());
        let mut wait = IDLE_PUBLISH_MS - idle_for % IDLE_PUBLISH_MS;
        if !inhibited {
            for notification in &self.idle_tables().notifications {
                if !notification.idled && notification.resource.is_alive() {
                    wait = wait.min(notification.timeout.saturating_sub(idle_for).max(1));
                }
            }
        }
        wait
    }

    /// How many idle notifications the session holds.
    #[must_use]
    fn idle_notifications(&mut self) -> usize {
        self.idle_tables().notifications()
    }
}

impl<T: Host> IdleNotifyExt for T {}
