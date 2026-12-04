//! `notifications`: the session's notification daemon, read through the services role's agent (`org.gnoblin.Notifications1`).
//!
//! Gnoblin's agent owns `org.freedesktop.Notifications`, stores and expires what applications send, and survives a reload of the plugin;
//! this module is the plugin's view of it. The client (`client`, with the feature `dbus`) runs on the library's D-Bus thread for the rest of
//! the process once the first generation gets the service. It follows the agent's name, reads what is open when the agent appears, and
//! folds each signal the agent sends into the [`Reading`] the service publishes ([`NOTIFICATIONS`]).
//!
//! What differs from the other services is that a notification's life is a sequence of events, not a state a generation can compare: it
//! was added, replaced, closed *for a reason*. So the reading keeps the last 256 events with a number each ([`Reading::events_after`]),
//! and a generation that is told remembers the number it was told up to and plays the rest, in order ([`tell`]). A generation that
//! attaches starts from the newest number and reads `open` as it is.
//!
//! The image of a notification is fetched by the client when the notification arrives, so `image()` answers from the reading and never
//! waits for the agent. `serve`, `stop`, `invoke`, `dismiss` and `reply` are core `operation`s ([`Reply`]): the call goes to the client's
//! thread as a [`Command`], and the client settles the operation once the agent has answered.

#[cfg(feature = "dbus")]
mod client;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Once};

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{ErrorCode, Fail, Obj, Res, Val};

use crate::backend::{Reason, Reply, ServiceReading};

/// How many events the reading keeps for a generation that has not run its turn yet.
const EVENTS_KEPT: usize = 256;

/// How much a notification matters, as the catalog's `urgency` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Urgency {
    Low,
    Normal,
    Critical,
}

impl Urgency {
    fn name(self) -> &'static str {
        match self {
            Urgency::Low => "low",
            Urgency::Normal => "normal",
            Urgency::Critical => "critical",
        }
    }

    /// The agent's number: 0 low, 2 critical, anything else normal.
    pub(crate) fn from_number(number: u8) -> Urgency {
        match number {
            0 => Urgency::Low,
            2 => Urgency::Critical,
            _ => Urgency::Normal,
        }
    }
}

/// Why a notification closed, as the catalog's `close_reason` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closing {
    Expired,
    Dismissed,
    Closed,
    Undefined,
}

impl Closing {
    fn name(self) -> &'static str {
        match self {
            Closing::Expired => "expired",
            Closing::Dismissed => "dismissed",
            Closing::Closed => "closed",
            Closing::Undefined => "undefined",
        }
    }

    /// The specification's number: 1 expired, 2 dismissed, 3 closed by the application, anything else undefined.
    pub(crate) fn from_number(number: u32) -> Closing {
        match number {
            1 => Closing::Expired,
            2 => Closing::Dismissed,
            3 => Closing::Closed,
            _ => Closing::Undefined,
        }
    }
}

/// One open notification, as the agent listed it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NotificationReading {
    pub(crate) id: u32,
    pub(crate) app_name: String,
    pub(crate) app_icon: String,
    pub(crate) desktop_entry: String,
    pub(crate) summary: String,
    pub(crate) body: String,
    pub(crate) urgency: Urgency,
    pub(crate) actions: Vec<(String, String)>,
    /// The PNG or file the agent has for it; fetched when the notification arrived.
    pub(crate) image: Option<Arc<[u8]>>,
    pub(crate) has_image: bool,
    pub(crate) expire_ms: i32,
    pub(crate) resident: bool,
    pub(crate) transient: bool,
    pub(crate) hints: Vec<String>,
}

impl NotificationReading {
    /// The properties that read differently in `self` and `other`, in catalog order. The id never changes under an id.
    fn differences(&self, other: &NotificationReading) -> Vec<&'static str> {
        [
            ("app_name", self.app_name != other.app_name),
            ("app_icon", self.app_icon != other.app_icon),
            ("desktop_entry", self.desktop_entry != other.desktop_entry),
            ("summary", self.summary != other.summary),
            ("body", self.body != other.body),
            ("urgency", self.urgency != other.urgency),
            ("actions", self.actions != other.actions),
            ("has_image", self.has_image != other.has_image),
            ("expire_ms", self.expire_ms != other.expire_ms),
            ("resident", self.resident != other.resident),
            ("transient", self.transient != other.transient),
            ("hints", self.hints != other.hints),
        ]
        .into_iter()
        .filter_map(|(name, differs)| differs.then_some(name))
        .collect()
    }
}

/// Something that happened to a notification.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Event {
    Added(NotificationReading),
    Replaced(NotificationReading),
    /// It closed; `last` is what it read.
    Closed {
        last: NotificationReading,
        reason: Closing,
    },
}

/// What the service reads besides the notifications.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Status {
    available: bool,
    reason: String,
    serving: bool,
    owner: String,
}

/// What the service reads: the agent's state, the open notifications, and what happened to them lately.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reading {
    /// Why the readings are not the agent's; [`Reason::None`] while they are.
    pub(crate) reason: Reason,
    pub(crate) serving: bool,
    pub(crate) owner: String,
    /// By id, which is the order they arrived in.
    pub(crate) open: BTreeMap<u32, NotificationReading>,
    /// The number of the newest event.
    seq: u64,
    /// The newest events, oldest first, each with its number.
    events: VecDeque<(u64, Event)>,
}

impl Reading {
    /// What the service reads before the client answered.
    const STARTING: Reading = Reading::without(Reason::Starting);

    /// A reading of no agent, for `reason`: nothing open, nothing served.
    pub(crate) const fn without(reason: Reason) -> Reading {
        Reading {
            reason,
            serving: false,
            owner: String::new(),
            open: BTreeMap::new(),
            seq: 0,
            events: VecDeque::new(),
        }
    }

    fn available(&self) -> bool {
        self.reason == Reason::None
    }

    fn status(&self) -> Status {
        Status {
            available: self.available(),
            reason: self.reason.text(),
            serving: self.serving,
            owner: self.owner.clone(),
        }
    }

    fn push(&mut self, event: Event) {
        self.seq += 1;
        self.events.push_back((self.seq, event));
        while self.events.len() > EVENTS_KEPT {
            self.events.pop_front();
        }
    }

    /// The events with a number above `seen`, oldest first.
    fn events_after(&self, seen: u64) -> Vec<Event> {
        self.events
            .iter()
            .filter(|(seq, _)| *seq > seen)
            .map(|(_, event)| event.clone())
            .collect()
    }

    /// The agent answered: its state and what it has open. Nothing is told for them; a generation reads them.
    pub(crate) fn connected(&mut self, serving: bool, owner: String, open: Vec<NotificationReading>) {
        self.reason = Reason::None;
        self.serving = serving;
        self.owner = owner;
        self.open = open
            .into_iter()
            .map(|notification| (notification.id, notification))
            .collect();
    }

    /// The agent left or cannot be reached, for `reason`: everything that was open closes as undefined, since nothing is kept without
    /// it, and nothing is served.
    pub(crate) fn agent_left(&mut self, reason: Reason) {
        for (_, last) in std::mem::take(&mut self.open) {
            self.push(Event::Closed {
                last,
                reason: Closing::Undefined,
            });
        }
        self.reason = reason;
        self.serving = false;
        self.owner.clear();
    }

    /// The agent took the name, gave it up, or saw another program take or leave it.
    pub(crate) fn state(&mut self, serving: bool, owner: String) {
        self.serving = serving;
        self.owner = owner;
    }

    /// A notification arrived. One that is open under its id already (the agent and the client disagree after a restart) is a
    /// replacement.
    pub(crate) fn added(&mut self, notification: NotificationReading) {
        let replaces = self.open.insert(notification.id, notification.clone()).is_some();
        self.push(if replaces {
            Event::Replaced(notification)
        } else {
            Event::Added(notification)
        });
    }

    /// An application sent a notification again under its id. One that is not open is added.
    pub(crate) fn replaced(&mut self, notification: NotificationReading) {
        self.added(notification);
    }

    /// The notification `id` closed, for `reason`. One that is not open is not told.
    pub(crate) fn closed(&mut self, id: u32, reason: Closing) {
        if let Some(last) = self.open.remove(&id) {
            self.push(Event::Closed { last, reason });
        }
    }
}

/// A call the plugin makes of the agent, which the client makes on its thread.
pub(crate) enum Command {
    /// `Serve` with these capabilities.
    Serve {
        capabilities: Vec<String>,
        reply: Reply,
    },
    Stop {
        reply: Reply,
    },
    Invoke {
        id: u32,
        key: String,
        reply: Reply,
    },
    Dismiss {
        id: u32,
        reply: Reply,
    },
    Answer {
        id: u32,
        text: String,
        reply: Reply,
    },
}

/// Sends `command` to the client; gives it back when the client is not connected to the agent.
fn send(command: Command) -> Result<(), Command> {
    #[cfg(feature = "dbus")]
    return client::send(command);
    #[cfg(not(feature = "dbus"))]
    Err(command)
}

impl Command {
    /// The operation of the command.
    fn into_reply(self) -> Reply {
        match self {
            Command::Serve { reply, .. }
            | Command::Stop { reply }
            | Command::Invoke { reply, .. }
            | Command::Dismiss { reply, .. }
            | Command::Answer { reply, .. } => reply,
        }
    }
}

/// The process's reading of the agent, which every generation's objects read.
static NOTIFICATIONS: ServiceReading<Reading> = ServiceReading::new(Reading::STARTING, tell);

/// What a generation's objects are: the service, the number of the last event it was told, and the handle of each notification it was
/// given or told of, which the library holds while the notification is open, so the notification is the same object each time.
struct NotificationsGeneration {
    service: Obj,
    seen: u64,
    status: Status,
    /// By id.
    handles: BTreeMap<u32, Obj>,
}

thread_local! {
    /// The generations of this thread that have the service.
    static GENERATIONS: RefCell<BTreeMap<GnoblinCtx, NotificationsGeneration>> = const { RefCell::new(BTreeMap::new()) };
}

/// The state of a `notification`: its id, and what it read when it was last told, which it keeps reading after it closed.
struct NotificationState {
    id: u32,
    last: NotificationReading,
}

/// Starts the client, once for the process.
fn start_client() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        #[cfg(feature = "dbus")]
        client::start();
        #[cfg(not(feature = "dbus"))]
        NOTIFICATIONS.modify(|reading| reading.agent_left(Reason::Unsupported));
    });
}

/// The generation of `cx` got the service: it is told every later change, and the client runs.
fn attach(cx: &Cx<'_>) -> Res<()> {
    let ctx = cx.ctx();
    let g = gnoblin_core::private::gnoblin_for(ctx).map_err(Fail::from)?;
    NOTIFICATIONS.subscribe(ctx, g.poster());
    let (seen, status) = NOTIFICATIONS.with_reading(|reading| (reading.seq, reading.status()));
    let generation = NotificationsGeneration {
        service: cx.me(),
        seen,
        status,
        handles: BTreeMap::new(),
    };
    GENERATIONS.with(|generations| generations.borrow_mut().insert(ctx, generation));
    start_client();
    Ok(())
}

/// Generation `ctx` ended: it is told nothing more, and its objects went with it.
pub(crate) fn forget(ctx: GnoblinCtx) {
    NOTIFICATIONS.unsubscribe(ctx);
    GENERATIONS.with(|generations| generations.borrow_mut().remove(&ctx));
}

/// The handle of the notification `last` in the generation of `cx`, made and held the first time.
fn notification_handle(cx: &Cx<'_>, last: &NotificationReading) -> Res<Obj> {
    let ctx = cx.ctx();
    if let Some(obj) = held(ctx, last.id) {
        return Ok(obj);
    }
    let obj = cx.spawn(
        "notification",
        NotificationState {
            id: last.id,
            last: last.clone(),
        },
    )?;
    cx.hold(obj)?;
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            generation.handles.insert(last.id, obj);
        }
    });
    Ok(obj)
}

/// The handle generation `ctx` holds for the notification `id`.
fn held(ctx: GnoblinCtx, id: u32) -> Option<Obj> {
    GENERATIONS.with(|generations| generations.borrow().get(&ctx)?.handles.get(&id).copied())
}

/// The turn a change posted to generation `ctx`: tells the events it has not been told, in order, and what differs in the service.
fn tell(ctx: GnoblinCtx) {
    let Some((service, seen, status)) = GENERATIONS.with(|generations| {
        let generation = generations.borrow();
        let generation = generation.get(&ctx)?;
        Some((generation.service, generation.seen, generation.status.clone()))
    }) else {
        return;
    };
    let (events, now, newest) =
        NOTIFICATIONS.with_reading(|reading| (reading.events_after(seen), reading.status(), reading.seq));
    if events.is_empty() && status == now {
        return;
    }
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            generation.seen = newest;
            generation.status = now.clone();
        }
    });
    let _ = crate::object::with_lib(|lib| {
        let _ = lib.with_cx(ctx, service, |cx| tell_changes(cx, &events, &status, &now));
        lib.flush(ctx);
    });
}

/// Tells the generation of `cx` (whose service `cx` is about) `events`, then what differs between the service's `told` status and `now`.
fn tell_changes(cx: &Cx<'_>, events: &[Event], told: &Status, now: &Status) {
    let ctx = cx.ctx();
    for event in events {
        match event {
            Event::Added(notification) => added(cx, notification),
            Event::Replaced(notification) => match held(ctx, notification.id) {
                Some(obj) => {
                    let old = cx.with_state::<NotificationState, _>(obj, |state| {
                        std::mem::replace(&mut state.last, notification.clone())
                    });
                    for name in old.iter().flat_map(|old| old.differences(notification)) {
                        cx.changed_on(obj, name);
                    }
                    cx.emit_on(obj, "replaced", Vec::new());
                    cx.emit("replaced", vec![cx.object_value(obj)]);
                }
                None => added(cx, notification),
            },
            Event::Closed { last, reason } => {
                let Ok(obj) = notification_handle(cx, last) else {
                    continue;
                };
                let _ = cx.with_state::<NotificationState, _>(obj, |state| state.last = last.clone());
                if let Ok(reason) = cx.enum_val("close_reason", reason.name()) {
                    cx.emit_on(obj, "closed", vec![reason.clone()]);
                    cx.emit("closed", vec![cx.object_value(obj), reason]);
                }
                cx.changed("open");
                let_go(cx, last.id, obj);
            }
        }
    }
    for (name, differs) in [
        ("available", told.available != now.available),
        ("reason", told.reason != now.reason),
        ("serving", told.serving != now.serving),
        ("owner", told.owner != now.owner),
    ] {
        if differs {
            cx.changed(name);
        }
    }
}

/// A notification arrived: its handle, the service's `added` and a change of `open`.
fn added(cx: &Cx<'_>, notification: &NotificationReading) {
    if let Ok(obj) = notification_handle(cx, notification) {
        let _ = cx.with_state::<NotificationState, _>(obj, |state| state.last = notification.clone());
        cx.emit("added", vec![cx.object_value(obj)]);
        cx.changed("open");
    }
}

/// The notification `id` closed: the library lets go of its handle once the signals that carry it are told, and forgets it.
fn let_go(cx: &Cx<'_>, id: u32, obj: Obj) {
    let ctx = cx.ctx();
    GENERATIONS.with(|generations| {
        if let Some(generation) = generations.borrow_mut().get_mut(&ctx) {
            generation.handles.remove(&id);
        }
    });
    cx.later_on(obj, move |cx| cx.unhold(obj));
}

/// The notification a getter reads: the reading's while it is open, else the last it read.
fn notification_now<R>(state: &NotificationState, read: impl FnOnce(&NotificationReading) -> R) -> R {
    NOTIFICATIONS.with_reading(|reading| read(reading.open.get(&state.id).unwrap_or(&state.last)))
}

/// The capabilities a `server_options` record asks for, in the names the specification gives them.
fn capabilities_of(cx: &Cx<'_>, options: Option<&Val>) -> Res<Vec<String>> {
    let Some(options) = options.filter(|value| !value.is_none()) else {
        return Ok(Vec::new());
    };
    let names = cx.record_fields("server_options")?;
    let mut capabilities = Vec::new();
    for (name, value) in names.into_iter().zip(options.record()?) {
        if value.is_none() || !value.bool()? {
            continue;
        }
        // The catalog spells them with underscores, the specification with hyphens.
        capabilities.push(name.replace('_', "-"));
    }
    Ok(capabilities)
}

/// A call of the plugin on the agent: the core operation the client settles. `make` builds the command from the reply, or says why the
/// call is not made; a failure settles the operation at once.
fn call(cx: &Cx<'_>, make: impl FnOnce(Reply) -> Result<Command, (Reply, (&'static str, String))>) -> Res<Val> {
    let reply = Reply::begin(cx.ctx())?;
    let handle = reply.handle();
    match make(reply) {
        Err((reply, failure)) => reply.settle(Err(failure)),
        Ok(command) => {
            if let Err(command) = send(command) {
                command.into_reply().settle(Err((
                    "unavailable",
                    "the notification agent is not on the session bus".to_owned(),
                )));
            }
        }
    }
    Ok(handle)
}

/// A call on the open notification `id`: it fails `not_found` when the notification closed.
fn on_notification(cx: &Cx<'_>, id: u32, make: impl FnOnce(Reply) -> Command) -> Res<Val> {
    call(cx, |reply| {
        if NOTIFICATIONS.with_reading(|reading| reading.open.contains_key(&id)) {
            Ok(make(reply))
        } else {
            Err((reply, ("not_found", format!("notification {id} has closed"))))
        }
    })
}

pub(crate) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<()>("notifications")
        .ctor(|cx, _| attach(cx))
        .get("available", |_, _| {
            Ok(Val::Bool(NOTIFICATIONS.with_reading(Reading::available)))
        })
        .get("reason", |_, _| {
            Ok(Val::Text(NOTIFICATIONS.with_reading(|reading| reading.reason.text())))
        })
        .get("serving", |_, _| {
            Ok(Val::Bool(NOTIFICATIONS.with_reading(|reading| reading.serving)))
        })
        .get("owner", |_, _| {
            Ok(Val::Text(NOTIFICATIONS.with_reading(|reading| reading.owner.clone())))
        })
        .get("open", |_, cx| {
            let open = NOTIFICATIONS.with_reading(|reading| reading.open.clone());
            let mut values = Vec::with_capacity(open.len());
            for notification in open.values() {
                values.push(cx.handout(notification_handle(cx, notification)?)?);
            }
            Ok(Val::List(values))
        })
        .method_ref("serve", |_, cx, args| {
            let capabilities = capabilities_of(cx, args.first())?;
            call(cx, |reply| Ok(Command::Serve { capabilities, reply }))
        })
        .method_ref("stop", |_, cx, _| call(cx, |reply| Ok(Command::Stop { reply })));
    let _ = builder
        .class::<NotificationState>("notification")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "a notification is read from `Notifications.open`, not made",
            ))
        })
        .get("id", |state, _| Ok(Val::Uint(u64::from(state.id))))
        .get("app_name", |state, _| {
            Ok(Val::Text(notification_now(state, |notification| {
                notification.app_name.clone()
            })))
        })
        .get("app_icon", |state, _| {
            Ok(Val::Text(notification_now(state, |notification| {
                notification.app_icon.clone()
            })))
        })
        .get("desktop_entry", |state, _| {
            Ok(Val::Text(notification_now(state, |notification| {
                notification.desktop_entry.clone()
            })))
        })
        .get("summary", |state, _| {
            Ok(Val::Text(notification_now(state, |notification| {
                notification.summary.clone()
            })))
        })
        .get("body", |state, _| {
            Ok(Val::Text(notification_now(state, |notification| {
                notification.body.clone()
            })))
        })
        .get("urgency", |state, cx| {
            cx.enum_val(
                "urgency",
                notification_now(state, |notification| notification.urgency).name(),
            )
        })
        .get("actions", |state, cx| {
            let actions = notification_now(state, |notification| notification.actions.clone());
            let mut values = Vec::with_capacity(actions.len());
            for (key, label) in actions {
                values.push(record(
                    cx,
                    "notification_action",
                    vec![Val::Text(key), Val::Text(label)],
                )?);
            }
            Ok(Val::List(values))
        })
        .get("has_image", |state, _| {
            Ok(Val::Bool(notification_now(state, |notification| {
                notification.has_image
            })))
        })
        .get("expire_ms", |state, _| {
            Ok(Val::Double(f64::from(notification_now(state, |notification| {
                notification.expire_ms
            }))))
        })
        .get("resident", |state, _| {
            Ok(Val::Bool(notification_now(state, |notification| notification.resident)))
        })
        .get("transient", |state, _| {
            Ok(Val::Bool(notification_now(state, |notification| {
                notification.transient
            })))
        })
        .get("hints", |state, _| {
            Ok(Val::List(notification_now(state, |notification| {
                notification.hints.iter().cloned().map(Val::Text).collect()
            })))
        })
        .method_ref("image", |state, _, _| {
            Ok(Val::Bytes(notification_now(state, |notification| {
                notification.image.as_deref().map(<[u8]>::to_vec).unwrap_or_default()
            })))
        })
        .method_ref("invoke", |state, cx, args| {
            let key = args[0].text()?.to_owned();
            on_notification(cx, state.id, |reply| Command::Invoke {
                id: state.id,
                key,
                reply,
            })
        })
        .method_ref("dismiss", |state, cx, _| {
            on_notification(cx, state.id, |reply| Command::Dismiss { id: state.id, reply })
        })
        .method_ref("reply", |state, cx, args| {
            let text = args[0].text()?.to_owned();
            on_notification(cx, state.id, |reply| Command::Answer {
                id: state.id,
                text,
                reply,
            })
        });
}

/// A record of `class` with the fields in the order of the catalog.
fn record(cx: &Cx<'_>, class: &str, fields: Vec<Val>) -> Res<Val> {
    Ok(Val::Record {
        class: cx.class_named(class)?,
        fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(id: u32, summary: &str) -> NotificationReading {
        NotificationReading {
            id,
            app_name: "app".to_owned(),
            app_icon: String::new(),
            desktop_entry: String::new(),
            summary: summary.to_owned(),
            body: String::new(),
            urgency: Urgency::Normal,
            actions: Vec::new(),
            image: None,
            has_image: false,
            expire_ms: -1,
            resident: false,
            transient: false,
            hints: Vec::new(),
        }
    }

    fn connected() -> Reading {
        let mut reading = Reading::STARTING;
        reading.connected(false, String::new(), Vec::new());
        reading
    }

    #[test]
    fn what_the_agent_lists_when_it_appears_is_open_and_is_not_an_event() {
        let mut reading = Reading::STARTING;
        assert!(!reading.available());
        reading.connected(true, String::new(), vec![notification(2, "b"), notification(1, "a")]);
        assert!(reading.available());
        assert_eq!(reading.open.keys().copied().collect::<Vec<_>>(), [1, 2], "by id");
        assert!(reading.events_after(0).is_empty());
    }

    #[test]
    fn the_events_of_a_notification_come_in_the_order_they_happened_and_after_a_number_only() {
        let mut reading = connected();
        reading.added(notification(1, "first"));
        reading.replaced(notification(1, "second"));
        reading.closed(1, Closing::Dismissed);
        let all = reading.events_after(0);
        assert!(matches!(&all[..], [
            Event::Added(first),
            Event::Replaced(second),
            Event::Closed { last, reason: Closing::Dismissed },
        ] if first.summary == "first" && second.summary == "second" && last.summary == "second"));
        assert_eq!(
            reading.events_after(2).len(),
            1,
            "a generation told up to 2 is told the third"
        );
        assert!(reading.events_after(3).is_empty());
        assert!(reading.open.is_empty());
    }

    #[test]
    fn closing_what_is_not_open_tells_nothing_and_replacing_what_is_not_open_adds() {
        let mut reading = connected();
        reading.closed(9, Closing::Expired);
        assert!(reading.events_after(0).is_empty());
        reading.replaced(notification(9, "late"));
        assert!(matches!(&reading.events_after(0)[..], [Event::Added(late)] if late.id == 9));
    }

    #[test]
    fn the_agent_leaving_closes_what_was_open_as_undefined_and_stops_serving() {
        let mut reading = connected();
        reading.state(true, String::new());
        reading.added(notification(1, "a"));
        reading.added(notification(2, "b"));
        let before = reading.seq;
        reading.agent_left(Reason::NotRunning);
        let told = reading.events_after(before);
        assert_eq!(told.len(), 2);
        assert!(told.iter().all(|event| matches!(
            event,
            Event::Closed {
                reason: Closing::Undefined,
                ..
            }
        )));
        assert!(reading.open.is_empty() && !reading.serving && !reading.available());
    }

    #[test]
    fn only_the_newest_events_are_kept() {
        let mut reading = connected();
        for id in 0..300 {
            reading.added(notification(id, "n"));
        }
        assert_eq!(reading.events.len(), EVENTS_KEPT);
        assert_eq!(reading.events_after(0).len(), EVENTS_KEPT);
        assert_eq!(reading.seq, 300);
    }

    #[test]
    fn a_replaced_notification_names_the_properties_that_differ_in_catalog_order() {
        let before = notification(1, "old");
        let mut after = before.clone();
        after.summary = "new".to_owned();
        after.urgency = Urgency::Critical;
        after.hints = vec!["x".to_owned()];
        assert_eq!(before.differences(&after), ["summary", "urgency", "hints"]);
        assert!(before.differences(&before).is_empty());
    }

    #[test]
    fn urgency_and_reason_numbers_read_as_the_specification_numbers_them() {
        assert_eq!(Urgency::from_number(0), Urgency::Low);
        assert_eq!(Urgency::from_number(1), Urgency::Normal);
        assert_eq!(Urgency::from_number(2), Urgency::Critical);
        assert_eq!(Urgency::from_number(9), Urgency::Normal);
        assert_eq!(
            [1, 2, 3, 4, 7].map(|number| Closing::from_number(number).name()),
            ["expired", "dismissed", "closed", "undefined", "undefined"]
        );
    }
}
