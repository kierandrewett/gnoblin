//! The agent's loop: the one place the open notifications change, the name is claimed and the signals are sent.
//!
//! The interfaces (`bus`) hand it [`Command`]s; a deadline of the [`Model`] and a change of the owner of
//! `org.freedesktop.Notifications` wake it too. Because one loop does it all, the signals leave in the order the changes were made, and a
//! notification that expires while no plugin is attached expires on time and is told to the application that sent it.

use std::time::Instant;

use async_io::Timer;
use futures_channel::mpsc::UnboundedReceiver;
use futures_lite::StreamExt as _;
use futures_lite::future::or;
use zbus::Connection;
use zbus::fdo::{self, NameOwnerChangedStream, RequestNameFlags, RequestNameReply};
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;

use crate::bus::{Command, Entry, FREEDESKTOP_NAME, FREEDESKTOP_PATH, Failure, PRIVATE_PATH, Private, Server, State};
use crate::model::{Event, Model, Reason, Refusal};

/// When the agent claims `org.freedesktop.Notifications`: the value of `notifications.server`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// When a plugin serves, and not before.
    Auto,
    /// At once, without a plugin.
    On,
    /// Never.
    Off,
}

/// What the agent advertises until a plugin says what it can show, in the mode `On`: the actions and the persistence it does have.
const DEFAULT_CAPABILITIES: [&str; 2] = ["actions", "persistence"];

/// What wakes the loop.
enum Wake {
    Command(Command),
    Owner,
    Deadline,
    /// Every sender is gone.
    Ended,
}

struct Agent {
    connection: Connection,
    mode: Mode,
    model: Model,
    state: State,
    /// A plugin has said what it can show, so the default capabilities of `On` are not its to replace.
    served_once: bool,
}

/// Runs the agent until [`Command::Shutdown`] or until the commands end.
pub async fn run(connection: Connection, mut commands: UnboundedReceiver<Command>, mode: Mode) {
    let mut agent = Agent {
        connection,
        mode,
        model: Model::new(),
        state: State::default(),
        served_once: false,
    };
    let Ok(dbus) = fdo::DBusProxy::new(&agent.connection).await else {
        gnoblin_log_failure("the bus proxy could not be made");
        return;
    };
    let Ok(mut owners) = dbus
        .receive_name_owner_changed_with_args(&[(0, FREEDESKTOP_NAME)])
        .await
    else {
        gnoblin_log_failure("the owner of the notification name could not be followed");
        return;
    };
    agent.refresh_owner().await;
    agent.apply_mode().await;
    loop {
        match next(&mut commands, &mut owners, agent.model.next_deadline()).await {
            Wake::Command(Command::Shutdown) | Wake::Ended => return,
            Wake::Command(command) => agent.command(command).await,
            Wake::Owner => agent.refresh_owner().await,
            Wake::Deadline => {
                let events = agent.model.expire(Instant::now());
                agent.tell(events).await;
            }
        }
    }
}

fn gnoblin_log_failure(words: &str) {
    crate::log::warn!(area = "services", "{words}, so notifications are not served");
}

/// The first of a command, a change of the owner of the name and the model's next deadline.
async fn next(
    commands: &mut UnboundedReceiver<Command>,
    owners: &mut NameOwnerChangedStream,
    deadline: Option<Instant>,
) -> Wake {
    let command = async { commands.next().await.map_or(Wake::Ended, Wake::Command) };
    let owner = async { owners.next().await.map_or(Wake::Ended, |_| Wake::Owner) };
    let due = async {
        match deadline {
            Some(at) => {
                Timer::at(at).await;
                Wake::Deadline
            }
            None => std::future::pending().await,
        }
    };
    or(or(command, owner), due).await
}

impl Agent {
    async fn command(&mut self, command: Command) {
        match command {
            Command::Capabilities(answer) => {
                let _ = answer.send(self.model.capabilities());
            }
            Command::Notify(request, answer) => {
                let outcome = self.notify(*request).await;
                let _ = answer.send(outcome);
            }
            Command::Close(id, answer) => {
                let events = self.model.close(id, Reason::Closed);
                self.tell(events).await;
                let _ = answer.send(());
            }
            Command::Serve(capabilities, answer) => {
                let outcome = self.serve(&capabilities).await;
                let _ = answer.send(outcome);
            }
            Command::Stop(answer) => {
                self.stop().await;
                let _ = answer.send(());
            }
            Command::State(answer) => {
                let _ = answer.send(self.state.clone());
            }
            Command::List(answer) => {
                let _ = answer.send(self.model.list());
            }
            Command::Invoke { id, key, token, answer } => {
                let outcome = self.model.invoke(id, &key, &token);
                let _ = answer.send(self.finish(outcome).await);
            }
            Command::Dismiss(id, answer) => {
                let outcome = self
                    .model
                    .get(id)
                    .map(|_| ())
                    .map(|()| self.model.close(id, Reason::Dismissed));
                let _ = answer.send(self.finish(outcome).await);
            }
            Command::Reply(id, text, answer) => {
                let outcome = self.model.reply(id, &text);
                let _ = answer.send(self.finish(outcome).await);
            }
            Command::Image(id, answer) => {
                let outcome = self.model.get(id).map_err(Failure::from).and_then(|notification| {
                    notification
                        .image
                        .clone()
                        .ok_or_else(|| Failure::Refused(Refusal::NotFound(format!("notification {id} has no image"))))
                });
                let _ = answer.send(outcome);
            }
            Command::Mode(mode, answer) => {
                self.mode = mode;
                self.apply_mode().await;
                let _ = answer.send(());
            }
            Command::Shutdown => {}
        }
    }

    /// Tells the events of a call that may be refused.
    async fn finish(&self, outcome: Result<Vec<Event>, Refusal>) -> Result<(), Failure> {
        let events = outcome?;
        self.tell(events).await;
        Ok(())
    }

    async fn notify(&mut self, request: crate::model::Request) -> Result<u32, Failure> {
        if !self.state.serving {
            return Err(Failure::NotServing);
        }
        let (id, events) = self.model.notify(request, Instant::now())?;
        self.tell(events).await;
        Ok(id)
    }

    /// Acts on the mode: `On` claims the name now (with the capabilities a plugin that has not said anything gets), `Off` gives it
    /// back, and `Auto` waits for a plugin.
    async fn apply_mode(&mut self) {
        match self.mode {
            Mode::Auto => {}
            Mode::On if self.state.serving => {}
            Mode::On => {
                if !self.served_once {
                    let defaults: Vec<String> = DEFAULT_CAPABILITIES.iter().map(|name| (*name).to_owned()).collect();
                    if let Err(refusal) = self.model.set_capabilities(&defaults) {
                        crate::log::warn!(area = "services", ?refusal, "the default capabilities were refused");
                    }
                }
                if let Err(failure) = self.claim().await {
                    crate::log::warn!(
                        area = "services",
                        ?failure,
                        "notifications.server is on but the name could not be claimed"
                    );
                }
            }
            Mode::Off => self.stop().await,
        }
    }

    /// Claims the name when the agent does not hold it, and advertises `capabilities`.
    async fn serve(&mut self, capabilities: &[String]) -> Result<(), Failure> {
        if self.mode == Mode::Off {
            return Err(Failure::Disabled);
        }
        self.model.set_capabilities(capabilities)?;
        self.served_once = true;
        if !self.state.serving {
            self.claim().await?;
        }
        Ok(())
    }

    /// Requests the name without queueing: the agent never takes it from another program.
    async fn claim(&mut self) -> Result<(), Failure> {
        let reply = self
            .connection
            .request_name_with_flags(FREEDESKTOP_NAME, RequestNameFlags::DO_NOT_QUEUE)
            .await;
        match reply {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                self.set_state(State {
                    serving: true,
                    owner: String::new(),
                })
                .await;
                Ok(())
            }
            Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
                self.refresh_owner().await;
                Err(Failure::Busy(self.state.owner.clone()))
            }
            Err(error) => Err(Failure::Bus(error.to_string())),
        }
    }

    /// Closes everything as undefined and gives the name back.
    async fn stop(&mut self) {
        if !self.state.serving {
            return;
        }
        let events = self.model.close_all(Reason::Undefined);
        self.tell(events).await;
        if let Err(error) = self.connection.release_name(FREEDESKTOP_NAME).await {
            crate::log::warn!(area = "services", %error, "the notification name could not be released");
        }
        self.set_state(State::default()).await;
        self.refresh_owner().await;
    }

    /// Reads who holds the name now: nobody, the agent, or another program.
    async fn refresh_owner(&mut self) {
        let holder = self.holder().await;
        let ours = holder
            .as_deref()
            .is_some_and(|holder| self.connection.unique_name().is_some_and(|me| me.as_str() == holder));
        let state = match holder {
            Some(_) if ours => State {
                serving: true,
                owner: String::new(),
            },
            Some(holder) => State {
                serving: false,
                owner: self.describe(&holder).await,
            },
            None => State::default(),
        };
        if state != self.state {
            self.set_state(state).await;
        }
    }

    /// The unique name that holds the notification name.
    async fn holder(&self) -> Option<String> {
        let bus = fdo::DBusProxy::new(&self.connection).await.ok()?;
        let name = BusName::try_from(FREEDESKTOP_NAME).ok()?;
        bus.get_name_owner(name).await.ok().map(|owner| owner.to_string())
    }

    /// The process name and unique name of `unique`, for a person: `mako (:1.42)`.
    async fn describe(&self, unique: &str) -> String {
        let pid = async {
            let bus = fdo::DBusProxy::new(&self.connection).await.ok()?;
            bus.get_connection_unix_process_id(BusName::try_from(unique).ok()?)
                .await
                .ok()
        }
        .await;
        let name = pid
            .and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        match name {
            Some(name) => format!("{name} ({unique})"),
            None => unique.to_owned(),
        }
    }

    async fn set_state(&mut self, state: State) {
        self.state = state;
        if let Ok(emitter) = SignalEmitter::new(&self.connection, PRIVATE_PATH)
            && let Err(error) = Private::state_changed(&emitter, self.state.serving, &self.state.owner).await
        {
            crate::log::warn!(area = "services", %error, "StateChanged could not be sent");
        }
    }

    /// Sends the signals of `events`, on both interfaces, in order.
    async fn tell(&self, events: Vec<Event>) {
        let (Ok(public), Ok(private)) = (
            SignalEmitter::new(&self.connection, FREEDESKTOP_PATH),
            SignalEmitter::new(&self.connection, PRIVATE_PATH),
        ) else {
            return;
        };
        for event in events {
            let sent = match &event {
                Event::Added(notification) => Private::added(&private, &Entry::from(notification)).await,
                Event::Replaced(notification) => Private::replaced(&private, &Entry::from(notification)).await,
                Event::Closed { id, reason } => {
                    let reason = *reason as u32;
                    let told = Server::notification_closed(&public, *id, reason).await;
                    told.and(Private::closed(&private, *id, reason).await)
                }
                Event::ActionInvoked { id, key } => Server::action_invoked(&public, *id, key).await,
                Event::ActivationToken { id, token } => Server::activation_token(&public, *id, token).await,
                Event::Replied { id, text } => Server::notification_replied(&public, *id, text).await,
            };
            if let Err(error) = sent {
                crate::log::warn!(area = "services", %error, ?event, "a notification signal could not be sent");
            }
        }
    }
}
