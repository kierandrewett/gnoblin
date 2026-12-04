//! The two interfaces on the bus, and the commands they hand the agent's loop.
//!
//! `org.freedesktop.Notifications` is the Desktop Notifications Specification 1.2 (plus `NotificationReplied`, which the inline reply
//! of the later drafts tells). `org.gnoblin.Notifications1` is the plugin's: it serves the library of `gnoblin.services.notifications`.
//! Neither holds state. A method turns its arguments into a [`Command`], hands it to the loop and waits for the answer, so everything that
//! changes is changed in one place, in order.

use std::collections::HashMap;
use std::sync::Arc;

use futures_channel::mpsc::UnboundedSender;
use futures_channel::oneshot;
use serde::{Deserialize, Serialize};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Type;
use zbus::{Connection, OwnedVariant, fdo};

use crate::model::{Notification, Refusal, Request};

/// The well-known name of the Desktop Notifications Specification.
pub const FREEDESKTOP_NAME: &str = "org.freedesktop.Notifications";
/// Where the specification's interface is served.
pub const FREEDESKTOP_PATH: &str = "/org/freedesktop/Notifications";
/// The name the plugin's library reaches the agent by, held from the start.
pub const PRIVATE_NAME: &str = "org.gnoblin.Notifications1";
/// Where the private interface is served.
pub const PRIVATE_PATH: &str = "/org/gnoblin/Notifications1";

/// What the specification's `GetServerInformation` answers as the server's name.
const SERVER_NAME: &str = "Gnoblin";
/// The specification this server speaks.
const SPEC_VERSION: &str = "1.2";

/// One notification on the private interface: `(usssyyay...)` in the order of the fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct Entry {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub desktop_entry: String,
    pub summary: String,
    pub body: String,
    /// 0 low, 1 normal, 2 critical.
    pub urgency: u8,
    /// The key and the label of each action.
    pub actions: Vec<(String, String)>,
    pub has_image: bool,
    /// -1 for the server's default, 0 for never, else milliseconds.
    pub expire_ms: i32,
    pub resident: bool,
    pub transient: bool,
    /// The names of the hints the application sent.
    pub hints: Vec<String>,
}

impl From<&Notification> for Entry {
    fn from(notification: &Notification) -> Entry {
        Entry {
            id: notification.id,
            app_name: notification.app_name.clone(),
            app_icon: notification.app_icon.clone(),
            desktop_entry: notification.desktop_entry.clone(),
            summary: notification.summary.clone(),
            body: notification.body.clone(),
            urgency: notification.urgency as u8,
            actions: notification.actions.clone(),
            has_image: notification.image.is_some(),
            expire_ms: notification.expire_ms,
            resident: notification.resident,
            transient: notification.transient,
            hints: notification.hints.clone(),
        }
    }
}

/// Whether the agent holds `org.freedesktop.Notifications`, and who does when it does not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub serving: bool,
    /// The holder of the name when it is another program: its process name and unique bus name. Empty otherwise.
    pub owner: String,
}

/// Why a call of the private interface failed, as its D-Bus error.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.gnoblin.Notifications1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// Another program holds `org.freedesktop.Notifications`: the words name it.
    Busy(String),
    /// `notifications.server` is `off`.
    Disabled(String),
    /// The agent does not hold the name, so there is nothing to act on.
    NotServing(String),
    NotFound(String),
    InvalidArgs(String),
    Unsupported(String),
    /// The caller runs in a sandbox.
    AccessDenied(String),
}

/// What the loop answers a command with when it cannot do it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Busy(String),
    Disabled,
    NotServing,
    Refused(Refusal),
    Bus(String),
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Failure {
        Failure::Refused(refusal)
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Error {
        match failure {
            Failure::Busy(owner) => Error::Busy(format!("{FREEDESKTOP_NAME} is held by {owner}")),
            Failure::Disabled => {
                Error::Disabled("notifications.server is off, so Gnoblin never claims the notification name".to_owned())
            }
            Failure::NotServing => Error::NotServing(not_serving()),
            Failure::Refused(Refusal::InvalidArgs(words)) => Error::InvalidArgs(words),
            Failure::Refused(Refusal::NotFound(words)) => Error::NotFound(words),
            Failure::Refused(Refusal::Unsupported(words)) => Error::Unsupported(words),
            Failure::Bus(words) => Error::ZBus(zbus::Error::Failure(words)),
        }
    }
}

impl From<Failure> for fdo::Error {
    fn from(failure: Failure) -> fdo::Error {
        match failure {
            Failure::Refused(Refusal::InvalidArgs(words)) => fdo::Error::InvalidArgs(words),
            Failure::Refused(Refusal::NotFound(words)) => fdo::Error::InvalidArgs(words),
            Failure::Refused(Refusal::Unsupported(words)) => fdo::Error::NotSupported(words),
            Failure::NotServing => fdo::Error::Failed(not_serving()),
            other => fdo::Error::Failed(format!("{other:?}")),
        }
    }
}

fn not_serving() -> String {
    format!("Gnoblin does not hold {FREEDESKTOP_NAME}: a plugin has not served notifications")
}

/// The answer to one command.
pub type Answer<T> = oneshot::Sender<T>;

/// What an interface asks the agent's loop to do.
pub enum Command {
    Capabilities(Answer<Vec<String>>),
    Notify(Box<Request>, Answer<Result<u32, Failure>>),
    Close(u32, Answer<()>),
    Serve(Vec<String>, Answer<Result<(), Failure>>),
    Stop(Answer<()>),
    State(Answer<State>),
    List(Answer<Vec<Notification>>),
    Invoke {
        id: u32,
        key: String,
        token: String,
        answer: Answer<Result<(), Failure>>,
    },
    Dismiss(u32, Answer<Result<(), Failure>>),
    Reply(u32, String, Answer<Result<(), Failure>>),
    Image(u32, Answer<Result<Arc<[u8]>, Failure>>),
    /// The configuration decided `notifications.server`.
    Mode(crate::agent::Mode, Answer<()>),
    /// The agent is dropped: the loop ends.
    Shutdown,
}

/// The way to the agent's loop, which the interfaces hold.
#[derive(Clone)]
pub struct Handle {
    commands: UnboundedSender<Command>,
}

impl Handle {
    pub fn new(commands: UnboundedSender<Command>) -> Handle {
        Handle { commands }
    }

    /// Sends `command` made with an answer slot, and waits for the answer: none when the loop has ended.
    async fn ask<T>(&self, command: impl FnOnce(Answer<T>) -> Command) -> Result<T, zbus::Error> {
        let (answer, received) = oneshot::channel();
        self.commands.unbounded_send(command(answer)).map_err(|_| ended())?;
        received.await.map_err(|_| ended())
    }

    /// Ends the loop.
    pub fn shutdown(&self) {
        let _ = self.commands.unbounded_send(Command::Shutdown);
    }

    /// Tells the loop what `notifications.server` came to be, and waits until it acted on it.
    pub fn set_mode(&self, mode: crate::agent::Mode) {
        let _ = futures_lite::future::block_on(self.ask(|answer| Command::Mode(mode, answer)));
    }
}

fn ended() -> zbus::Error {
    zbus::Error::Failure("the notification agent has stopped".to_owned())
}

/// `org.freedesktop.Notifications`.
pub struct Server {
    pub handle: Handle,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    /// What the server can show: `body`, and what a plugin that serves asked for.
    async fn get_capabilities(&self) -> fdo::Result<Vec<String>> {
        Ok(self.handle.ask(Command::Capabilities).await?)
    }

    /// Shows a notification, or replaces the one `replaces_id` names. Answers its id.
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> fdo::Result<u32> {
        let request = Request {
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            hints: crate::hints::parse(&hints),
            expire_timeout,
        };
        Ok(self
            .handle
            .ask(|answer| Command::Notify(Box::new(request), answer))
            .await??)
    }

    /// Closes a notification; `NotificationClosed` tells it with the reason 3.
    async fn close_notification(&self, id: u32) -> fdo::Result<()> {
        Ok(self.handle.ask(|answer| Command::Close(id, answer)).await?)
    }

    /// The name, vendor, version and specification version of this server.
    async fn get_server_information(&self) -> (String, String, String, String) {
        (
            SERVER_NAME.to_owned(),
            SERVER_NAME.to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
            SPEC_VERSION.to_owned(),
        )
    }

    /// A notification closed, and why: 1 expired, 2 dismissed by the user, 3 closed by `CloseNotification`, 4 undefined.
    #[zbus(signal)]
    pub async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    /// The user chose an action.
    #[zbus(signal)]
    pub async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;

    /// The token the application may use to take focus for the window it opens in answer to the action.
    #[zbus(signal)]
    pub async fn activation_token(emitter: &SignalEmitter<'_>, id: u32, activation_token: &str) -> zbus::Result<()>;

    /// The user typed an answer to a notification that has an inline reply.
    #[zbus(signal)]
    pub async fn notification_replied(emitter: &SignalEmitter<'_>, id: u32, text: &str) -> zbus::Result<()>;
}

/// `org.gnoblin.Notifications1`: the plugin's side. Every method refuses a caller in a sandbox.
pub struct Private {
    pub handle: Handle,
}

impl Private {
    /// Refuses `header`'s sender when its process is in a sandbox.
    async fn only_the_session(connection: &Connection, header: &Header<'_>) -> Result<(), Error> {
        let sender = header
            .sender()
            .ok_or_else(|| Error::AccessDenied("the call carried no sender".to_owned()))?;
        let pid = match fdo::DBusProxy::new(connection).await {
            Ok(bus) => bus
                .get_connection_unix_process_id(zbus::names::BusName::from(sender.to_owned()))
                .await
                .ok(),
            Err(_) => None,
        };
        match crate::sandbox::refusal(std::path::Path::new("/proc"), pid) {
            None => Ok(()),
            Some(words) => Err(Error::AccessDenied(format!("{PRIVATE_NAME} is the plugin's: {words}"))),
        }
    }

    async fn ask<T>(
        &self,
        connection: &Connection,
        header: &Header<'_>,
        command: impl FnOnce(Answer<T>) -> Command,
    ) -> Result<T, Error> {
        Private::only_the_session(connection, header).await?;
        Ok(self.handle.ask(command).await?)
    }
}

#[zbus::interface(name = "org.gnoblin.Notifications1")]
impl Private {
    /// Claims `org.freedesktop.Notifications` and advertises `capabilities` (besides `body`). Claiming it again only changes the
    /// capabilities. Fails `Busy` naming the holder when another program has the name, and `Disabled` when the configuration says never.
    async fn serve(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        capabilities: Vec<String>,
    ) -> Result<(), Error> {
        Ok(self
            .ask(connection, &header, |answer| Command::Serve(capabilities, answer))
            .await??)
    }

    /// Closes every notification as undefined and gives the name back.
    async fn stop(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.ask(connection, &header, Command::Stop).await
    }

    /// Whether the agent holds the name, and who does when it does not.
    async fn state(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(bool, String), Error> {
        let state = self.ask(connection, &header, Command::State).await?;
        Ok((state.serving, state.owner))
    }

    /// The open notifications, oldest first.
    async fn list(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<Entry>, Error> {
        let open = self.ask(connection, &header, Command::List).await?;
        Ok(open.iter().map(Entry::from).collect())
    }

    /// Tells the application that the user chose the action `key` of notification `id`, with `token` as its activation token when
    /// that is not empty.
    async fn invoke_action(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        id: u32,
        key: String,
        token: String,
    ) -> Result<(), Error> {
        Ok(self
            .ask(connection, &header, |answer| Command::Invoke { id, key, token, answer })
            .await??)
    }

    /// Closes the notification `id` as dismissed by the user.
    async fn dismiss(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        id: u32,
    ) -> Result<(), Error> {
        Ok(self
            .ask(connection, &header, |answer| Command::Dismiss(id, answer))
            .await??)
    }

    /// Tells the application the user's inline reply `text`.
    async fn reply(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        id: u32,
        text: String,
    ) -> Result<(), Error> {
        Ok(self
            .ask(connection, &header, |answer| Command::Reply(id, text, answer))
            .await??)
    }

    /// The image of notification `id`: a PNG for `image-data`, the file's bytes for an `image-path`.
    async fn image(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        id: u32,
    ) -> Result<Vec<u8>, Error> {
        let image = self
            .ask(connection, &header, |answer| Command::Image(id, answer))
            .await??;
        Ok(image.to_vec())
    }

    /// A notification arrived.
    #[zbus(signal)]
    pub async fn added(emitter: &SignalEmitter<'_>, notification: &Entry) -> zbus::Result<()>;

    /// An application sent a notification that replaces an open one: the new fields, under the same id.
    #[zbus(signal)]
    pub async fn replaced(emitter: &SignalEmitter<'_>, notification: &Entry) -> zbus::Result<()>;

    /// A notification closed, for the reason `NotificationClosed` numbers.
    #[zbus(signal)]
    pub async fn closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    /// The agent took the name, gave it up, or saw another program take or leave it.
    #[zbus(signal)]
    pub async fn state_changed(emitter: &SignalEmitter<'_>, serving: bool, owner: &str) -> zbus::Result<()>;
}
