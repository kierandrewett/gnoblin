//! The client of the session's privacy agent, `org.gnoblin.Privacy` on the session bus.
//!
//! It runs on a thread of the library's own, started once for the process, and never on a shell's thread. It follows whether the agent's
//! name has an owner, so an agent that starts after the shell (the services role starting late, or restarting) is read from the moment it
//! appears. While the agent is there, the client subscribes to `ActivityChanged` and then asks `GetActivity`, so no change between the
//! two is missed, and folds each triple the signal carries.

use futures_lite::StreamExt as _;
use zbus::fdo::NameOwnerChangedStream;
use zbus::{Connection, Proxy};

use super::{Reading, Reason};
use crate::backend::ServiceReading;
use crate::dbus::Woken;

/// The agent's bus name, object path and interface.
const AGENT: (&str, &str, &str) = ("org.gnoblin.Privacy", "/org/gnoblin/Privacy", "org.gnoblin.Privacy");

/// Starts the thread that follows the agent for the rest of the process and publishes into `shared`.
pub(super) fn start(shared: &'static ServiceReading<Reading>) {
    crate::dbus::start(
        "gnoblin-services-privacy",
        move || follow(shared),
        |error| shared.publish(Reading::without(Reason::NoBus(error))),
    );
}

/// Connects to the session bus and follows the agent for as long as the connection lives.
async fn follow(shared: &'static ServiceReading<Reading>) {
    let error = match watch(shared).await {
        Ok(()) => "the session bus closed the connection".to_owned(),
        Err(error) => error.to_string(),
    };
    shared.publish(Reading::without(Reason::NoBus(error)));
}

async fn watch(shared: &ServiceReading<Reading>) -> zbus::Result<()> {
    let connection = Connection::session().await?;
    crate::dbus::follow_name(
        &connection,
        AGENT.0,
        async |owners| read_while_owned(&connection, owners, shared).await,
        || shared.publish(Reading::without(Reason::NotRunning)),
    )
    .await
}

/// Reads the agent and folds each change it signals, until its name changes hands (`true`) or a stream ends (`false`).
async fn read_while_owned(
    connection: &Connection,
    owners: &mut NameOwnerChangedStream,
    shared: &ServiceReading<Reading>,
) -> zbus::Result<bool> {
    let agent = Proxy::new(connection, AGENT.0, AGENT.1, AGENT.2).await?;
    let mut changes = agent.receive_signal("ActivityChanged").await?;
    let (available, microphone, camera): (bool, bool, bool) = agent.call("GetActivity", &()).await?;
    shared.publish(Reading::from_activity(available, microphone, camera));
    loop {
        let mut triple = None;
        let woken = crate::dbus::woken(
            async {
                let message = changes.next().await?;
                triple = Some(message.body().deserialize::<(bool, bool, bool)>());
                Some(())
            },
            owners,
        )
        .await;
        match woken {
            Some(Woken::Changed) => {
                if let Some(triple) = triple {
                    let (available, microphone, camera) = triple?;
                    shared.publish(Reading::from_activity(available, microphone, camera));
                }
            }
            Some(Woken::Owner) => return Ok(true),
            None => return Ok(false),
        }
    }
}
