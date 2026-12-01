//! The client of UPower on the system bus.
//!
//! It runs on the library's D-Bus thread, started once for the process, and never on a shell's thread: a generation reads what it last
//! published. It follows whether `org.freedesktop.UPower` has an owner (`NameOwnerChanged`), so a UPower that starts after the shell, or
//! restarts, is read from the moment it appears.

use futures_lite::StreamExt as _;
use zbus::names::{BusName, WellKnownName};
use zbus::{Connection, fdo};

use super::{Reading, Reason};
use crate::backend::Shared;

/// UPower's bus name.
const UPOWER: &str = "org.freedesktop.UPower";

/// Starts the D-Bus thread, which follows UPower for the rest of the process and publishes into `shared`.
pub(super) fn start(shared: &'static Shared<Reading>) {
    let started = std::thread::Builder::new()
        .name("gnoblin-services-dbus".into())
        .spawn(move || futures_lite::future::block_on(follow(shared)));
    if let Err(error) = started {
        shared.publish(Reading::without(Reason::NoBus(format!(
            "the D-Bus thread did not start: {error}"
        ))));
    }
}

/// Connects to the system bus and follows UPower's name for as long as the connection lives.
async fn follow(shared: &'static Shared<Reading>) {
    let watched = async {
        let connection = Connection::system().await?;
        let dbus = fdo::DBusProxy::new(&connection).await?;
        let mut owners = dbus.receive_name_owner_changed_with_args(&[(0, UPOWER)]).await?;
        let name = BusName::WellKnown(WellKnownName::from_static_str_unchecked(UPOWER));
        loop {
            let reading = if dbus.name_has_owner(name.clone()).await? {
                Reading::answered()
            } else {
                Reading::without(Reason::NotRunning)
            };
            shared.publish(reading);
            if owners.next().await.is_none() {
                return Ok::<(), zbus::Error>(());
            }
        }
    };
    let error = match watched.await {
        Ok(()) => "the system bus closed the connection".to_owned(),
        Err(error) => error.to_string(),
    };
    shared.publish(Reading::without(Reason::NoBus(error)));
}
