//! The notification daemon of the services role: `org.freedesktop.Notifications` and the private `org.gnoblin.Notifications1`.
//!
//! Gnoblin draws nothing here. The agent stores, expires and routes notifications; a plugin draws them through the library of
//! `gnoblin.services.notifications`, which reaches the agent over the private interface.
//!
//! # When the name is claimed
//!
//! [`Mode::Auto`] (the configuration's default) claims `org.freedesktop.Notifications` when a plugin calls `Serve`, and never before:
//! with no plugin serving the name stays free for Mako, dunst or whatever the user runs. [`Mode::On`] claims it when the agent starts,
//! and keeps what arrives for the first plugin that lists it. [`Mode::Off`] never claims it. The agent requests the name without
//! queueing and never takes it from another program; the private name is held from the start in every mode, so a plugin can ask who
//! holds the notification name and why `Serve` was refused.
//!
//! The name is held until the session ends or a plugin calls `Stop`. A reload or a crash of the plugin never releases it, and the open
//! notifications survive both: they are listed to the next plugin, and they expire on time in the meantime.
//!
//! # Failure modes
//!
//! - **No session bus**, or the private name is taken (a second agent): nothing is served, and [`start`] says so with `None`.
//! - **Another program holds the notification name**: `Serve` fails `Busy` naming it, and the name is not taken.
//! - **A sandboxed caller of the private interface** is refused (`AccessDenied`): see `sandbox`.
//! - **A hint of the wrong type, an image that is not pixels**: ignored, never a refusal; the notification is shown without it.
//!
//! The model (`model`) is pure and unit-tested; the loop (`agent`) is the only thing that changes it, so signals go out in the order
//! the changes were made.

use std::thread::JoinHandle;

use futures_channel::mpsc::unbounded;
use futures_lite::future::block_on;
use zbus::Connection;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

mod agent;
mod bus;
mod hints;
mod image;
mod model;
mod sandbox;

pub use agent::Mode;
pub use bus::{Entry, FREEDESKTOP_NAME, FREEDESKTOP_PATH, PRIVATE_NAME, PRIVATE_PATH};

gnoblin_log::logger!(log = "notifications");

/// The agent, running: dropping it stops the loop and lets the connection go, which gives both names back.
pub struct Notifications {
    handle: bus::Handle,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Notifications {
    fn drop(&mut self) {
        self.handle.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Notifications {
    /// Applies the value `notifications.server` came to be: `On` claims the name now, `Off` gives it back (closing what is open as
    /// undefined), and `Auto` changes nothing. The services role calls it once, when the configuration has decided.
    pub fn set_mode(&self, mode: Mode) {
        self.handle.set_mode(mode);
    }
}

/// Starts the agent on the session bus the environment names. `None` when there is no bus or the private name is taken; each is logged.
#[must_use]
pub fn start(mode: Mode) -> Option<Notifications> {
    match block_on(Connection::session()) {
        Ok(connection) => start_on(connection, mode),
        Err(error) => {
            log::info!(area = "services", %error, "no session bus, so no notification agent");
            None
        }
    }
}

/// Starts the agent on `connection`, which a test connects to a bus of its own.
#[must_use]
pub fn start_on(connection: Connection, mode: Mode) -> Option<Notifications> {
    let (commands, receiver) = unbounded();
    let handle = bus::Handle::new(commands);
    // The objects exist before the private name does, so the first call a plugin makes finds them.
    let served = block_on(async {
        let objects = connection.object_server();
        objects
            .at(FREEDESKTOP_PATH, bus::Server { handle: handle.clone() })
            .await?;
        objects
            .at(PRIVATE_PATH, bus::Private { handle: handle.clone() })
            .await?;
        connection
            .request_name_with_flags(PRIVATE_NAME, RequestNameFlags::DO_NOT_QUEUE)
            .await
    });
    match served {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
            log::warn!(
                area = "services",
                "{PRIVATE_NAME} is already owned, so notifications are not served"
            );
            return None;
        }
        Err(error) => {
            log::warn!(area = "services", %error, "the notification interfaces could not be served");
            return None;
        }
    }
    let thread = std::thread::Builder::new()
        .name("gnoblin-notifications".to_owned())
        .spawn(move || block_on(agent::run(connection, receiver, mode)));
    match thread {
        Ok(thread) => {
            log::info!(area = "services", ?mode, "notification agent served");
            Some(Notifications {
                handle,
                thread: Some(thread),
            })
        }
        Err(error) => {
            log::warn!(area = "services", %error, "the notification agent's thread could not start");
            None
        }
    }
}
