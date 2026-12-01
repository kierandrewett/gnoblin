//! The client of UPower on the system bus.
//!
//! It runs on the library's D-Bus thread, started once for the process, and never on a shell's thread: a generation reads what it last
//! published. It follows whether `org.freedesktop.UPower` has an owner (`NameOwnerChanged`), so a UPower that starts after the shell, or
//! restarts, is read from the moment it appears. While UPower is there, the client reads every property of the manager
//! (`/org/freedesktop/UPower`) and of the display device, and reads them again each time one of the two says a property changed
//! (`PropertiesChanged`): the signals are subscribed before the first read, so no change between the two is missed.

use futures_lite::StreamExt as _;
use zbus::fdo::{self, PropertiesProxy};
use zbus::names::{BusName, InterfaceName, WellKnownName};
use zbus::{Connection, Variant};

use super::{Prop, Props, Reading, Reason};
use crate::backend::ServiceReading;

/// UPower's bus name.
const UPOWER: &str = "org.freedesktop.UPower";

/// The manager's path and interface: `OnBattery`.
const MANAGER: (&str, &str) = ("/org/freedesktop/UPower", "org.freedesktop.UPower");

/// The display device's path and interface: the battery of the whole machine.
const DISPLAY_DEVICE: (&str, &str) = (
    "/org/freedesktop/UPower/devices/DisplayDevice",
    "org.freedesktop.UPower.Device",
);

/// Starts the D-Bus thread, which follows UPower for the rest of the process and publishes into `shared`.
pub(super) fn start(shared: &'static ServiceReading<Reading>) {
    let started = std::thread::Builder::new()
        .name("gnoblin-services-dbus".into())
        .spawn(move || futures_lite::future::block_on(follow(shared)));
    if let Err(error) = started {
        shared.publish(Reading::without(Reason::NoBus(format!(
            "the D-Bus thread did not start: {error}"
        ))));
    }
}

/// Connects to the system bus and follows UPower for as long as the connection lives.
async fn follow(shared: &'static ServiceReading<Reading>) {
    let error = match watch(shared).await {
        Ok(()) => "the system bus closed the connection".to_owned(),
        Err(error) => error.to_string(),
    };
    shared.publish(Reading::without(Reason::NoBus(error)));
}

async fn watch(shared: &ServiceReading<Reading>) -> zbus::Result<()> {
    let connection = Connection::system().await?;
    let dbus = fdo::DBusProxy::new(&connection).await?;
    let mut owners = dbus.receive_name_owner_changed_with_args(&[(0, UPOWER)]).await?;
    let name = BusName::WellKnown(WellKnownName::from_static_str_unchecked(UPOWER));
    loop {
        if dbus.name_has_owner(name.clone()).await? {
            match read_while_owned(&connection, &mut owners, shared).await {
                Ok(true) => continue,
                Ok(false) => return Ok(()),
                // UPower answered nothing it could be read by (it is leaving the bus): it is read again when its name changes hands.
                Err(_) => shared.publish(Reading::without(Reason::NotRunning)),
            }
        } else {
            shared.publish(Reading::without(Reason::NotRunning));
        }
        if owners.next().await.is_none() {
            return Ok(());
        }
    }
}

/// What woke the client while UPower is there.
enum Woken {
    /// A property of the manager or the display device changed.
    Changed,
    /// UPower's name changed hands.
    Owner,
}

/// Reads UPower and reads it again at every change, until its name changes hands (`true`) or a stream ends (`false`).
async fn read_while_owned(
    connection: &Connection,
    owners: &mut fdo::NameOwnerChangedStream,
    shared: &ServiceReading<Reading>,
) -> zbus::Result<bool> {
    let manager = properties(connection, MANAGER.0).await?;
    let device = properties(connection, DISPLAY_DEVICE.0).await?;
    let mut manager_changes = manager.receive_properties_changed().await?;
    let mut device_changes = device.receive_properties_changed().await?;
    shared.publish(read(&manager, &device).await?);
    loop {
        let woken = futures_lite::future::or(
            async { manager_changes.next().await.map(|_| Woken::Changed) },
            futures_lite::future::or(async { device_changes.next().await.map(|_| Woken::Changed) }, async {
                owners.next().await.map(|_| Woken::Owner)
            }),
        )
        .await;
        match woken {
            Some(Woken::Changed) => shared.publish(read(&manager, &device).await?),
            Some(Woken::Owner) => return Ok(true),
            None => return Ok(false),
        }
    }
}

/// The properties interface of UPower's object at `path`.
async fn properties<'a>(connection: &Connection, path: &'static str) -> zbus::Result<PropertiesProxy<'a>> {
    PropertiesProxy::builder(connection)
        .destination(UPOWER)
        .path(path)
        .build()
        .await
}

/// Every property of the manager and the display device, folded into a reading.
async fn read(manager: &PropertiesProxy<'_>, device: &PropertiesProxy<'_>) -> zbus::Result<Reading> {
    let manager = all(manager, MANAGER.1).await?;
    let device = all(device, DISPLAY_DEVICE.1).await?;
    Ok(Reading::from_upower(&manager, &device))
}

async fn all(proxy: &PropertiesProxy<'_>, interface: &'static str) -> zbus::Result<Props> {
    let values = proxy
        .get_all(InterfaceName::from_static_str_unchecked(interface))
        .await?;
    Ok(values
        .into_iter()
        .filter_map(|(name, value)| prop_of(&value).map(|prop| (name, prop)))
        .collect())
}

/// A property's value, when it is of a kind the fold reads.
fn prop_of(value: &Variant<'_>) -> Option<Prop> {
    match value {
        Variant::Bool(value) => Some(Prop::Bool(*value)),
        Variant::F64(value) => Some(Prop::Double(*value)),
        Variant::U32(value) => Some(Prop::Int(i64::from(*value))),
        Variant::I64(value) => Some(Prop::Int(*value)),
        Variant::U64(value) => i64::try_from(*value).ok().map(Prop::Int),
        Variant::I32(value) => Some(Prop::Int(i64::from(*value))),
        Variant::Variant(inner) => prop_of(inner),
        _ => None,
    }
}
