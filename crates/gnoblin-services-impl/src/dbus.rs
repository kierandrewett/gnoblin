//! What the library's clients of D-Bus services share: a thread of their own, and following a bus name.
//!
//! Each client (UPower's on the system bus, the session's privacy agent on the session bus) runs on a thread the library starts once for
//! the process, and never on a shell's thread: a generation reads what the client last published. A client follows whether its service's
//! name has an owner (`NameOwnerChanged`), so a service that starts after the shell, or restarts, is read from the moment it appears.

use futures_lite::StreamExt as _;
use zbus::Connection;
use zbus::fdo::{self, NameOwnerChangedStream};
use zbus::names::{BusName, WellKnownName};

/// Starts the thread `name` that runs `client` to its end; `failed` gets the error when the thread cannot start.
pub(crate) fn start<F>(name: &str, client: impl FnOnce() -> F + Send + 'static, failed: impl FnOnce(String))
where
    F: Future<Output = ()>,
{
    let started = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || futures_lite::future::block_on(client()));
    if let Err(error) = started {
        failed(format!("the D-Bus thread did not start: {error}"));
    }
}

/// Follows the bus name `name` on `connection` for as long as the connection lives. While the name has an owner, `owned` reads the
/// service, and returns when the name changes hands (`true`) or a stream ended (`false`); `absent` is told while it has none, and when
/// `owned` failed because the service answered nothing it could be read by (it is leaving the bus).
pub(crate) async fn follow_name(
    connection: &Connection,
    name: &'static str,
    mut owned: impl AsyncFnMut(&mut NameOwnerChangedStream) -> zbus::Result<bool>,
    absent: impl Fn(),
) -> zbus::Result<()> {
    let dbus = fdo::DBusProxy::new(connection).await?;
    let mut owners = dbus.receive_name_owner_changed_with_args(&[(0, name)]).await?;
    let bus_name = BusName::WellKnown(WellKnownName::from_static_str_unchecked(name));
    loop {
        if dbus.name_has_owner(bus_name.clone()).await? {
            match owned(&mut owners).await {
                Ok(true) => continue,
                Ok(false) => return Ok(()),
                Err(_) => absent(),
            }
        } else {
            absent();
        }
        if owners.next().await.is_none() {
            return Ok(());
        }
    }
}

/// What woke a client while its service is there.
pub(crate) enum Woken {
    /// The service said something it serves changed.
    Changed,
    /// The service's name changed hands.
    Owner,
}

/// Waits for the first of `changed` (the service said something changed; `None` once its stream ended) and a change of the owner of the
/// name `owners` follows. `None` when the stream that woke it ended.
pub(crate) async fn woken(
    changed: impl Future<Output = Option<()>>,
    owners: &mut NameOwnerChangedStream,
) -> Option<Woken> {
    futures_lite::future::or(async { changed.await.map(|()| Woken::Changed) }, async {
        owners.next().await.map(|_| Woken::Owner)
    })
    .await
}
