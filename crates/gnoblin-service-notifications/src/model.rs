//! The notifications that are open, and the rules that change them.
//!
//! Nothing here touches a bus or a clock: time is an argument, and each change returns the [`Event`]s the bus layer tells. The agent's
//! loop is the only caller, so the order of the events is the order the signals go out in.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a notification that asked for the server's default stays (`expire_timeout` of -1), unless it is critical.
pub const DEFAULT_EXPIRE: Duration = Duration::from_secs(5);

/// How many notifications are open at most. One more closes the oldest as `undefined`, so an application in a loop cannot grow the
/// agent without bound.
pub const MAX_OPEN: usize = 256;

/// How many actions one notification may have.
pub const MAX_ACTIONS: usize = 32;

/// The most bytes the summary and the body may each have.
pub const MAX_TEXT: usize = 64 * 1024;

/// The capabilities a plugin may ask the agent to advertise, besides `body`, which it always does.
pub const CAPABILITIES: [&str; 7] = [
    "actions",
    "body-hyperlinks",
    "body-images",
    "body-markup",
    "icon-static",
    "inline-reply",
    "persistence",
];

/// What a notification says about how much it matters (the `urgency` hint).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Urgency {
    Low = 0,
    #[default]
    Normal = 1,
    Critical = 2,
}

impl Urgency {
    /// The urgency a hint's number names; any other number reads as normal, as the specification leaves it open.
    #[must_use]
    pub fn from_hint(number: i64) -> Urgency {
        match number {
            0 => Urgency::Low,
            2 => Urgency::Critical,
            _ => Urgency::Normal,
        }
    }
}

/// Why a notification closed, with the numbers `NotificationClosed` carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// It was on the screen long enough.
    Expired = 1,
    /// The user dismissed it, or acted on it.
    Dismissed = 2,
    /// The application that sent it called `CloseNotification`.
    Closed = 3,
    /// Anything else: the agent stopped serving, or made room.
    Undefined = 4,
}

/// The hints of a `Notify` the agent keeps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hints {
    pub urgency: Urgency,
    pub resident: bool,
    pub transient: bool,
    pub desktop_entry: String,
    /// The image the notification carries, as a PNG or the file `image-path` names.
    pub image: Option<Arc<[u8]>>,
    /// The names of every hint the application sent, sorted.
    pub names: Vec<String>,
}

/// A `Notify` call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    /// Keys and labels, alternating, as `Notify` sends them.
    pub actions: Vec<String>,
    pub hints: Hints,
    /// Milliseconds: -1 for the server's default, 0 for never.
    pub expire_timeout: i32,
}

/// One open notification.
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub desktop_entry: String,
    pub summary: String,
    pub body: String,
    pub urgency: Urgency,
    /// Key and label of each action.
    pub actions: Vec<(String, String)>,
    pub image: Option<Arc<[u8]>>,
    /// As the application sent it: -1 for the server's default, 0 for never.
    pub expire_ms: i32,
    pub resident: bool,
    pub transient: bool,
    pub hints: Vec<String>,
    /// When it closes by itself; none for one that stays until it is closed.
    pub expires_at: Option<Instant>,
}

/// Something the bus layer tells, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Added(Notification),
    Replaced(Notification),
    Closed { id: u32, reason: Reason },
    ActionInvoked { id: u32, key: String },
    ActivationToken { id: u32, token: String },
    Replied { id: u32, text: String },
}

/// Why the model refused a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    InvalidArgs(String),
    NotFound(String),
    Unsupported(String),
}

/// The open notifications and the capabilities the agent advertises.
#[derive(Debug)]
pub struct Model {
    open: BTreeMap<u32, Notification>,
    last_id: u32,
    capabilities: BTreeSet<&'static str>,
}

impl Default for Model {
    fn default() -> Model {
        Model::new()
    }
}

impl Model {
    /// No notification, and `body` only.
    #[must_use]
    pub fn new() -> Model {
        Model {
            open: BTreeMap::new(),
            last_id: 0,
            capabilities: BTreeSet::new(),
        }
    }

    /// Advertises `requested` and `body`.
    ///
    /// # Errors
    ///
    /// [`Refusal::InvalidArgs`] naming a capability the agent does not know; nothing changes then.
    pub fn set_capabilities(&mut self, requested: &[String]) -> Result<(), Refusal> {
        let mut capabilities = BTreeSet::new();
        for name in requested {
            if name == "body" {
                continue;
            }
            let known = CAPABILITIES
                .iter()
                .find(|known| **known == name.as_str())
                .ok_or_else(|| {
                    Refusal::InvalidArgs(format!(
                        "`{name}` is not a capability of this server (one of body, {})",
                        CAPABILITIES.join(", ")
                    ))
                })?;
            capabilities.insert(*known);
        }
        self.capabilities = capabilities;
        Ok(())
    }

    /// What `GetCapabilities` answers: `body` and what a plugin asked for.
    #[must_use]
    pub fn capabilities(&self) -> Vec<String> {
        std::iter::once("body")
            .chain(self.capabilities.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    fn has(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }

    fn allocate(&mut self) -> u32 {
        loop {
            self.last_id = self.last_id.checked_add(1).unwrap_or(1);
            if !self.open.contains_key(&self.last_id) {
                return self.last_id;
            }
        }
    }

    /// A `Notify`: the new notification's id and what to tell. An application that replaces an id that is open keeps the id; one that
    /// names an id that is not open gets a new one.
    ///
    /// # Errors
    ///
    /// [`Refusal::InvalidArgs`] for actions that are not pairs or are too many, text past [`MAX_TEXT`], or an `expire_timeout` below -1.
    pub fn notify(&mut self, request: Request, now: Instant) -> Result<(u32, Vec<Event>), Refusal> {
        if !request.actions.len().is_multiple_of(2) {
            return Err(Refusal::InvalidArgs(
                "actions come as a key and a label each, so their number must be even".to_owned(),
            ));
        }
        if request.actions.len() / 2 > MAX_ACTIONS {
            return Err(Refusal::InvalidArgs(format!(
                "a notification has at most {MAX_ACTIONS} actions"
            )));
        }
        for (field, text) in [("summary", &request.summary), ("body", &request.body)] {
            if text.len() > MAX_TEXT {
                return Err(Refusal::InvalidArgs(format!(
                    "the {field} has {} bytes, and at most {MAX_TEXT} are kept",
                    text.len()
                )));
            }
        }
        if request.expire_timeout < -1 {
            return Err(Refusal::InvalidArgs(format!(
                "expire_timeout is -1, 0 or milliseconds, not {}",
                request.expire_timeout
            )));
        }
        let mut events = Vec::new();
        let replacing = request.replaces_id != 0 && self.open.contains_key(&request.replaces_id);
        let id = if replacing {
            request.replaces_id
        } else {
            if self.open.len() >= MAX_OPEN
                && let Some(oldest) = self.open.keys().next().copied()
            {
                events.extend(self.close(oldest, Reason::Undefined));
            }
            self.allocate()
        };
        let actions = if self.has("actions") {
            request
                .actions
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[key, label]| (key.clone(), label.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let expires_at = match request.expire_timeout {
            0 => None,
            -1 if request.hints.urgency == Urgency::Critical => None,
            -1 => Some(now + DEFAULT_EXPIRE),
            milliseconds => Some(now + Duration::from_millis(u64::from(milliseconds.unsigned_abs()))),
        };
        let notification = Notification {
            id,
            app_name: request.app_name,
            app_icon: request.app_icon,
            desktop_entry: request.hints.desktop_entry,
            summary: request.summary,
            body: request.body,
            urgency: request.hints.urgency,
            actions,
            image: request.hints.image,
            expire_ms: request.expire_timeout,
            resident: request.hints.resident,
            transient: request.hints.transient,
            hints: request.hints.names,
            expires_at,
        };
        self.open.insert(id, notification.clone());
        events.push(if replacing {
            Event::Replaced(notification)
        } else {
            Event::Added(notification)
        });
        Ok((id, events))
    }

    /// Closes the notification `id` for `reason`; nothing happens for an id that is not open.
    pub fn close(&mut self, id: u32, reason: Reason) -> Vec<Event> {
        if self.open.remove(&id).is_some() {
            vec![Event::Closed { id, reason }]
        } else {
            Vec::new()
        }
    }

    /// Closes every notification for `reason`, oldest first.
    pub fn close_all(&mut self, reason: Reason) -> Vec<Event> {
        std::mem::take(&mut self.open)
            .into_keys()
            .map(|id| Event::Closed { id, reason })
            .collect()
    }

    /// Closes the notifications whose time came, as expired.
    pub fn expire(&mut self, now: Instant) -> Vec<Event> {
        let due: Vec<u32> = self
            .open
            .values()
            .filter(|notification| notification.expires_at.is_some_and(|at| at <= now))
            .map(|notification| notification.id)
            .collect();
        due.into_iter().flat_map(|id| self.close(id, Reason::Expired)).collect()
    }

    /// When the next notification is due to expire.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.open
            .values()
            .filter_map(|notification| notification.expires_at)
            .min()
    }

    /// The open notifications, oldest first.
    #[must_use]
    pub fn list(&self) -> Vec<Notification> {
        self.open.values().cloned().collect()
    }

    /// The notification `id`.
    ///
    /// # Errors
    ///
    /// [`Refusal::NotFound`] when it is not open.
    pub fn get(&self, id: u32) -> Result<&Notification, Refusal> {
        self.open
            .get(&id)
            .ok_or_else(|| Refusal::NotFound(format!("no notification {id} is open")))
    }

    /// The user (or the plugin for them) chose the action `key` of `id`. A `token` that is not empty is told first, as `ActivationToken`.
    /// A notification that is not `resident` closes as dismissed afterwards.
    ///
    /// # Errors
    ///
    /// [`Refusal::NotFound`] for an id that is not open or a key the notification has no action for.
    pub fn invoke(&mut self, id: u32, key: &str, token: &str) -> Result<Vec<Event>, Refusal> {
        let notification = self.get(id)?;
        if !notification.actions.iter().any(|(action, _)| action == key) {
            return Err(Refusal::NotFound(format!("notification {id} has no action `{key}`")));
        }
        let resident = notification.resident;
        let mut events = Vec::new();
        if !token.is_empty() {
            events.push(Event::ActivationToken {
                id,
                token: token.to_owned(),
            });
        }
        events.push(Event::ActionInvoked {
            id,
            key: key.to_owned(),
        });
        if !resident {
            events.extend(self.close(id, Reason::Dismissed));
        }
        Ok(events)
    }

    /// The user typed `text` as the answer to `id`. Closes it as dismissed unless it is `resident`.
    ///
    /// # Errors
    ///
    /// [`Refusal::Unsupported`] unless `inline-reply` is advertised, [`Refusal::NotFound`] for an id that is not open.
    pub fn reply(&mut self, id: u32, text: &str) -> Result<Vec<Event>, Refusal> {
        if !self.has("inline-reply") {
            return Err(Refusal::Unsupported(
                "this server does not advertise inline-reply: serve with inline_reply set".to_owned(),
            ));
        }
        let resident = self.get(id)?.resident;
        let mut events = vec![Event::Replied {
            id,
            text: text.to_owned(),
        }];
        if !resident {
            events.extend(self.close(id, Reason::Dismissed));
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(summary: &str) -> Request {
        Request {
            app_name: "app".to_owned(),
            summary: summary.to_owned(),
            expire_timeout: -1,
            ..Request::default()
        }
    }

    fn with_actions() -> Model {
        let mut model = Model::new();
        model
            .set_capabilities(&["actions".to_owned()])
            .expect("a known capability");
        model
    }

    fn actions(keys: &[&str]) -> Vec<String> {
        keys.iter()
            .flat_map(|key| [(*key).to_owned(), format!("label {key}")])
            .collect()
    }

    #[test]
    fn a_notification_gets_the_next_id_and_is_told_as_added() {
        let mut model = Model::new();
        let now = Instant::now();
        let (first, events) = model.notify(request("one"), now).expect("accepted");
        assert_eq!(first, 1);
        assert!(matches!(&events[..], [Event::Added(n)] if n.id == 1 && n.summary == "one"));
        let (second, _) = model.notify(request("two"), now).expect("accepted");
        assert_eq!(second, 2);
        assert_eq!(model.list().len(), 2);
    }

    #[test]
    fn replacing_an_open_id_keeps_it_and_tells_replaced() {
        let mut model = Model::new();
        let now = Instant::now();
        let (id, _) = model.notify(request("old"), now).expect("accepted");
        let mut again = request("new");
        again.replaces_id = id;
        let (same, events) = model.notify(again, now).expect("accepted");
        assert_eq!(same, id);
        assert!(matches!(&events[..], [Event::Replaced(n)] if n.summary == "new"));
        assert_eq!(model.list().len(), 1);
    }

    #[test]
    fn replacing_an_id_that_is_not_open_makes_a_new_notification() {
        let mut model = Model::new();
        let mut again = request("x");
        again.replaces_id = 77;
        let (id, events) = model.notify(again, Instant::now()).expect("accepted");
        assert_eq!(id, 1);
        assert!(matches!(&events[..], [Event::Added(_)]));
    }

    #[test]
    fn expiry_follows_the_timeout_the_application_sent() {
        let mut model = Model::new();
        let now = Instant::now();
        let mut quick = request("quick");
        quick.expire_timeout = 100;
        let mut never = request("never");
        never.expire_timeout = 0;
        let mut critical = request("critical");
        critical.hints.urgency = Urgency::Critical;
        let (quick, _) = model.notify(quick, now).expect("accepted");
        let (never, _) = model.notify(never, now).expect("accepted");
        let (critical, _) = model.notify(critical, now).expect("accepted");
        let (normal, _) = model.notify(request("normal"), now).expect("accepted");
        assert_eq!(model.next_deadline(), Some(now + Duration::from_millis(100)));
        assert_eq!(
            model.expire(now + Duration::from_millis(100)),
            [Event::Closed {
                id: quick,
                reason: Reason::Expired
            }]
        );
        assert_eq!(
            model.expire(now + DEFAULT_EXPIRE),
            [Event::Closed {
                id: normal,
                reason: Reason::Expired
            }]
        );
        let left: Vec<u32> = model.list().iter().map(|n| n.id).collect();
        assert_eq!(left, [never, critical], "0 and a critical default never expire");
        assert_eq!(model.next_deadline(), None);
    }

    #[test]
    fn actions_are_kept_only_while_the_capability_is_advertised() {
        let mut model = Model::new();
        let mut asks = request("a");
        asks.actions = actions(&["yes"]);
        let (id, _) = model.notify(asks.clone(), Instant::now()).expect("accepted");
        assert!(model.get(id).expect("open").actions.is_empty());
        let mut model = with_actions();
        let (id, _) = model.notify(asks, Instant::now()).expect("accepted");
        assert_eq!(
            model.get(id).expect("open").actions,
            [("yes".to_owned(), "label yes".to_owned())]
        );
    }

    #[test]
    fn a_notification_the_model_cannot_keep_is_refused_with_the_reason() {
        let mut model = Model::new();
        let now = Instant::now();
        let mut odd = request("odd");
        odd.actions = vec!["lonely".to_owned()];
        assert!(matches!(model.notify(odd, now), Err(Refusal::InvalidArgs(words)) if words.contains("even")));
        let mut many = request("many");
        many.actions = actions(&vec!["k"; MAX_ACTIONS + 1]);
        assert!(matches!(model.notify(many, now), Err(Refusal::InvalidArgs(_))));
        let mut long = request("long");
        long.body = "x".repeat(MAX_TEXT + 1);
        assert!(matches!(model.notify(long, now), Err(Refusal::InvalidArgs(words)) if words.contains("body")));
        let mut negative = request("negative");
        negative.expire_timeout = -5;
        assert!(matches!(model.notify(negative, now), Err(Refusal::InvalidArgs(words)) if words.contains("-5")));
        assert!(model.list().is_empty(), "a refused call leaves nothing behind");
    }

    #[test]
    fn the_oldest_makes_room_when_too_many_are_open() {
        let mut model = Model::new();
        let now = Instant::now();
        for number in 0..MAX_OPEN {
            model.notify(request(&number.to_string()), now).expect("accepted");
        }
        let (_, events) = model.notify(request("last"), now).expect("accepted");
        assert!(matches!(
            &events[..],
            [
                Event::Closed {
                    id: 1,
                    reason: Reason::Undefined
                },
                Event::Added(_)
            ]
        ));
        assert_eq!(model.list().len(), MAX_OPEN);
    }

    #[test]
    fn invoking_an_action_tells_the_token_then_the_action_then_closes() {
        let mut model = with_actions();
        let mut asks = request("a");
        asks.actions = actions(&["yes"]);
        let (id, _) = model.notify(asks, Instant::now()).expect("accepted");
        let events = model.invoke(id, "yes", "tok").expect("the action exists");
        assert_eq!(
            events,
            [
                Event::ActivationToken {
                    id,
                    token: "tok".to_owned()
                },
                Event::ActionInvoked {
                    id,
                    key: "yes".to_owned()
                },
                Event::Closed {
                    id,
                    reason: Reason::Dismissed
                },
            ]
        );
        assert!(model.list().is_empty());
    }

    #[test]
    fn a_resident_notification_stays_after_its_action_and_an_empty_token_is_not_told() {
        let mut model = with_actions();
        let mut asks = request("a");
        asks.actions = actions(&["yes"]);
        asks.hints.resident = true;
        let (id, _) = model.notify(asks, Instant::now()).expect("accepted");
        let events = model.invoke(id, "yes", "").expect("the action exists");
        assert_eq!(
            events,
            [Event::ActionInvoked {
                id,
                key: "yes".to_owned()
            }]
        );
        assert_eq!(model.list().len(), 1);
    }

    #[test]
    fn an_action_the_notification_lacks_and_an_id_that_is_closed_are_not_found() {
        let mut model = with_actions();
        let mut asks = request("a");
        asks.actions = actions(&["yes"]);
        let (id, _) = model.notify(asks, Instant::now()).expect("accepted");
        assert!(matches!(model.invoke(id, "no", ""), Err(Refusal::NotFound(words)) if words.contains("`no`")));
        assert!(matches!(model.invoke(id + 1, "yes", ""), Err(Refusal::NotFound(_))));
        assert_eq!(model.list().len(), 1, "a refusal changes nothing");
    }

    #[test]
    fn a_reply_needs_the_inline_reply_capability() {
        let mut model = Model::new();
        let (id, _) = model.notify(request("a"), Instant::now()).expect("accepted");
        assert!(matches!(model.reply(id, "hi"), Err(Refusal::Unsupported(_))));
        model
            .set_capabilities(&["inline-reply".to_owned()])
            .expect("a known capability");
        assert_eq!(
            model.reply(id, "hi").expect("replied"),
            [
                Event::Replied {
                    id,
                    text: "hi".to_owned()
                },
                Event::Closed {
                    id,
                    reason: Reason::Dismissed
                },
            ]
        );
    }

    #[test]
    fn capabilities_are_checked_and_body_is_always_there() {
        let mut model = Model::new();
        assert_eq!(model.capabilities(), ["body"]);
        model
            .set_capabilities(&["body".to_owned(), "persistence".to_owned(), "actions".to_owned()])
            .expect("known");
        assert_eq!(model.capabilities(), ["body", "actions", "persistence"]);
        let refused = model.set_capabilities(&["actions".to_owned(), "sound".to_owned()]);
        assert!(matches!(refused, Err(Refusal::InvalidArgs(words)) if words.contains("`sound`")));
        assert_eq!(
            model.capabilities(),
            ["body", "actions", "persistence"],
            "a refused set changes nothing"
        );
    }

    #[test]
    fn closing_tells_once_and_close_all_tells_each_oldest_first() {
        let mut model = Model::new();
        let now = Instant::now();
        let (one, _) = model.notify(request("1"), now).expect("accepted");
        let (two, _) = model.notify(request("2"), now).expect("accepted");
        assert_eq!(
            model.close(one, Reason::Closed),
            [Event::Closed {
                id: one,
                reason: Reason::Closed
            }]
        );
        assert!(model.close(one, Reason::Closed).is_empty());
        assert_eq!(
            model.close_all(Reason::Undefined),
            [Event::Closed {
                id: two,
                reason: Reason::Undefined
            }]
        );
        assert!(model.list().is_empty());
    }
}
