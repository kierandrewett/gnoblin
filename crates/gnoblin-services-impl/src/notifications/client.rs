//! The client of the services role's notification agent: `org.gnoblin.Notifications1` on the session bus.
//!
//! It runs on the library's D-Bus thread, started once for the process, and never on a plugin's thread: a generation reads what it last
//! published. It follows whether the agent's name has an owner, so an agent that starts after the plugin (the services role starting
//! late, or restarting) is read from the moment it appears. While the agent is there, the client subscribes to the agent's signals and
//! then asks for its state and its notifications, so no change between the two is missed, and folds each signal; a notification that
//! arrives with an image has the image fetched before it is told. The plugin's calls (`serve`, `invoke`, ...) arrive on a channel and
//! settle their operation when the agent's method has returned.
//!
//! A call made before the client has had its first answer waits in the channel (a plugin calls `serve` in its first lines, and the client
//! connects while the plugin starts). A call made while the agent is not on the bus fails at once, and so does one still waiting when the
//! agent leaves.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_lite::StreamExt as _;
use futures_lite::future::or;
use serde::Deserialize;
use zbus::fdo::NameOwnerChangedStream;
use zbus::message::Type;
use zbus::zvariant::Type as VariantType;
use zbus::{Connection, MatchRule, MessageStream, Proxy};

use super::{Closing, Command, NOTIFICATIONS, NotificationReading, Reading, Urgency};
use crate::backend::Reason;
use crate::dbus::{ended, failure, follow_name, within};

/// The agent's bus name, object path and interface.
const AGENT: (&str, &str, &str) = (
    "org.gnoblin.Notifications1",
    "/org/gnoblin/Notifications1",
    "org.gnoblin.Notifications1",
);

/// What the words of a failure call the agent.
const AGENT_WORDS: &str = "the notification agent";

/// Where the plugin's calls go.
enum Link {
    /// The client has not been answered yet, or the agent changed hands: calls wait.
    Waiting(UnboundedSender<Command>),
    /// The agent is read: calls go to it.
    Connected(UnboundedSender<Command>),
    /// The agent is not on the bus, or the session bus is gone: calls fail.
    Absent,
}

static LINK: Mutex<Link> = Mutex::new(Link::Absent);

fn link() -> MutexGuard<'static, Link> {
    // A panic while the lock was held left a link that is whole (it is replaced in one assignment), so it is still used.
    LINK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends `command` to the client; gives it back when the agent is not on the bus.
pub(super) fn send(command: Command) -> Result<(), Command> {
    match &*link() {
        Link::Waiting(sender) | Link::Connected(sender) => {
            sender.unbounded_send(command).map_err(|error| error.into_inner())
        }
        Link::Absent => Err(command),
    }
}

/// The calls that wait fail: nobody will answer them.
fn fail_waiting(commands: &RefCell<Option<UnboundedReceiver<Command>>>, words: &str) {
    if let Some(receiver) = commands.borrow_mut().as_mut() {
        while let Ok(command) = receiver.try_recv() {
            command.into_reply().settle(Err(("unavailable", words.to_owned())));
        }
    }
}

/// One notification as the agent sends it: the signature of its `Entry`, field for field.
#[derive(Debug, Deserialize, VariantType)]
struct WireEntry {
    id: u32,
    app_name: String,
    app_icon: String,
    desktop_entry: String,
    summary: String,
    body: String,
    urgency: u8,
    actions: Vec<(String, String)>,
    has_image: bool,
    expire_ms: i32,
    resident: bool,
    transient: bool,
    hints: Vec<String>,
}

impl WireEntry {
    /// The notification, with the image the client fetched for it.
    fn into_reading(self, image: Option<Arc<[u8]>>) -> NotificationReading {
        NotificationReading {
            id: self.id,
            app_name: self.app_name,
            app_icon: self.app_icon,
            desktop_entry: self.desktop_entry,
            summary: self.summary,
            body: self.body,
            urgency: Urgency::from_number(self.urgency),
            actions: self.actions,
            image,
            has_image: self.has_image,
            expire_ms: self.expire_ms,
            resident: self.resident,
            transient: self.transient,
            hints: self.hints,
        }
    }
}

/// Starts the D-Bus thread, which follows the agent for the rest of the process and publishes into [`NOTIFICATIONS`]. Calls the plugin
/// makes from now on wait for its first answer.
pub(super) fn start() {
    let (sender, receiver) = unbounded();
    *link() = Link::Waiting(sender.clone());
    crate::dbus::start(
        "gnoblin-services-notifications",
        move || follow(sender, receiver),
        |error| {
            *link() = Link::Absent;
            NOTIFICATIONS.modify(|reading| reading.agent_left(Reason::NoBus(error)));
        },
    );
}

/// Connects to the session bus and follows the agent for as long as the connection lives.
async fn follow(sender: UnboundedSender<Command>, receiver: UnboundedReceiver<Command>) {
    let commands = RefCell::new(Some(receiver));
    let error = ended(watch(&sender, &commands), "the session bus closed the connection").await;
    *link() = Link::Absent;
    fail_waiting(&commands, "the session bus is gone");
    NOTIFICATIONS.modify(|reading| reading.agent_left(Reason::NoBus(error)));
}

async fn watch(
    sender: &UnboundedSender<Command>,
    commands: &RefCell<Option<UnboundedReceiver<Command>>>,
) -> zbus::Result<()> {
    let connection = Connection::session().await?;
    follow_name(
        &connection,
        AGENT.0,
        async |owners| read_while_owned(&connection, owners, sender, commands).await,
        || {
            *link() = Link::Absent;
            fail_waiting(commands, "the notification agent is not on the session bus");
            NOTIFICATIONS.modify(|reading| reading.agent_left(Reason::NotRunning));
        },
    )
    .await
}

/// What woke the client.
enum Wake {
    /// The agent sent a signal.
    Signal(zbus::Message),
    /// The plugin asked for something.
    Command(Command),
    /// The agent's name changed hands.
    Owner,
    /// A stream ended: the connection is gone.
    Ended,
}

async fn next_event(
    signals: &mut MessageStream,
    commands: &mut UnboundedReceiver<Command>,
    owners: &mut NameOwnerChangedStream,
) -> Wake {
    let signal = async {
        loop {
            match signals.next().await {
                Some(Ok(message)) => return Wake::Signal(message),
                Some(Err(_)) => {}
                None => return Wake::Ended,
            }
        }
    };
    let command = async { commands.next().await.map_or(Wake::Ended, Wake::Command) };
    let owner = async { owners.next().await.map_or(Wake::Ended, |_| Wake::Owner) };
    or(or(signal, command), owner).await
}

/// Reads the agent and folds what it tells, until its name changes hands (`true`) or a stream ends (`false`).
async fn read_while_owned(
    connection: &Connection,
    owners: &mut NameOwnerChangedStream,
    sender: &UnboundedSender<Command>,
    commands: &RefCell<Option<UnboundedReceiver<Command>>>,
) -> zbus::Result<bool> {
    let agent = Proxy::new(connection, AGENT.0, AGENT.1, AGENT.2).await?;
    // Subscribing comes before the reading, so nothing the agent tells in between is lost.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(AGENT.0)
        .path(AGENT.1)
        .interface(AGENT.2)
        .build()?;
    let mut signals = MessageStream::for_match_rule(rule, connection, None).await?;
    // An agent that took the name over from another one has not told what closed with the old: it closed.
    NOTIFICATIONS.modify(|reading| reading.agent_left(Reason::Starting));
    let (serving, owner): (bool, String) = within(agent.call("State", &())).await?;
    let entries: Vec<WireEntry> = within(agent.call("List", &())).await?;
    let mut open = Vec::with_capacity(entries.len());
    for entry in entries {
        open.push(with_image(&agent, entry).await);
    }
    NOTIFICATIONS.modify(|reading| reading.connected(serving, owner, open));
    *link() = Link::Connected(sender.clone());
    // The receiver is this function's while the agent is read; calls that wait while it is not are failed by whoever has it then.
    let Some(mut receiver) = commands.borrow_mut().take() else {
        return Ok(false);
    };
    let outcome = loop {
        match next_event(&mut signals, &mut receiver, owners).await {
            Wake::Signal(message) => signalled(&agent, &message).await,
            Wake::Command(command) => commanded(&agent, command).await,
            Wake::Owner => break Ok(true),
            Wake::Ended => break Ok(false),
        }
    };
    *commands.borrow_mut() = Some(receiver);
    *link() = Link::Waiting(sender.clone());
    outcome
}

/// The notification `entry`, with its image fetched when it has one.
async fn with_image(agent: &Proxy<'_>, entry: WireEntry) -> NotificationReading {
    let image = if entry.has_image {
        match within(agent.call::<_, _, Vec<u8>>("Image", &(entry.id,))).await {
            Ok(bytes) if !bytes.is_empty() => Some(Arc::from(bytes)),
            _ => None,
        }
    } else {
        None
    };
    entry.into_reading(image)
}

/// The agent signalled: a notification came, was replaced or closed, or the name changed hands.
async fn signalled(agent: &Proxy<'_>, message: &zbus::Message) {
    let header = message.header();
    let Some(member) = header.member().map(|member| member.as_str().to_owned()) else {
        return;
    };
    let body = message.body();
    match member.as_str() {
        "Added" | "Replaced" => {
            let Ok(entry) = body.deserialize::<WireEntry>() else {
                return;
            };
            let notification = with_image(agent, entry).await;
            NOTIFICATIONS.modify(|reading: &mut Reading| {
                if member == "Added" {
                    reading.added(notification);
                } else {
                    reading.replaced(notification);
                }
            });
        }
        "Closed" => {
            if let Ok((id, reason)) = body.deserialize::<(u32, u32)>() {
                NOTIFICATIONS.modify(|reading| reading.closed(id, Closing::from_number(reason)));
            }
        }
        "StateChanged" => {
            if let Ok((serving, owner)) = body.deserialize::<(bool, String)>() {
                NOTIFICATIONS.modify(|reading| reading.state(serving, owner));
            }
        }
        _ => {}
    }
}

/// Reads the agent's state again, so a call that changed it is read before the plugin is told it succeeded.
async fn refresh_state(agent: &Proxy<'_>) {
    if let Ok((serving, owner)) = within(agent.call::<_, _, (bool, String)>("State", &())).await {
        NOTIFICATIONS.modify(|reading| reading.state(serving, owner));
    }
}

/// The plugin asked for a call on the agent: it is made, and the operation settles with how it went.
async fn commanded(agent: &Proxy<'_>, command: Command) {
    let (reply, outcome, changes_state) = match command {
        Command::Serve { capabilities, reply } => (
            reply,
            within(agent.call::<_, _, ()>("Serve", &(capabilities,))).await,
            true,
        ),
        Command::Stop { reply } => (reply, within(agent.call::<_, _, ()>("Stop", &())).await, true),
        // The library sends no activation token: a plugin cannot mint one a compositor accepts (design/contrib-services.md, Phase 4).
        Command::Invoke { id, key, reply } => (
            reply,
            within(agent.call::<_, _, ()>("InvokeAction", &(id, key, ""))).await,
            false,
        ),
        Command::Dismiss { id, reply } => (reply, within(agent.call::<_, _, ()>("Dismiss", &(id,))).await, false),
        Command::Answer { id, text, reply } => {
            (reply, within(agent.call::<_, _, ()>("Reply", &(id, text))).await, false)
        }
    };
    if changes_state {
        refresh_state(agent).await;
    }
    reply.settle(outcome.map_err(|error| failure(AGENT_WORDS, &error)));
}
