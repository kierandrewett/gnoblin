//! What the library's clients of D-Bus services share: a thread of their own, and following a bus name.
//!
//! Each client (UPower's on the system bus, the session's privacy agent on the session bus) runs on a thread the library starts once for
//! the process, and never on a plugin's thread: a generation reads what the client last published. A client follows whether its service's
//! name has an owner (`NameOwnerChanged`), so a service that starts after the plugin, or restarts, is read from the moment it appears.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_io::Timer;
use futures_lite::StreamExt as _;
use futures_lite::future::or;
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

/// How a client's whole life on its bus ended, as the words of the `no-bus` reason: the error that ended `watch`, or `closed` when the bus
/// ended the connection without one.
pub(crate) async fn ended(watch: impl Future<Output = zbus::Result<()>>, closed: &str) -> String {
    match watch.await {
        Ok(()) => closed.to_owned(),
        Err(error) => error.to_string(),
    }
}

/// A bus name of a namespace (`org.mpris.MediaPlayer2.vlc` of `org.mpris.MediaPlayer2`) changed hands.
pub(crate) struct NameChange {
    pub(crate) name: String,
    /// The connection that owned it, none when nobody did.
    pub(crate) old: Option<String>,
    /// The connection that owns it now, none when nobody does.
    pub(crate) new: Option<String>,
}

/// Follows every bus name that starts with `prefix.` for a client that serves many instances of one interface (the media players): the
/// names that are owned now, and each change of an owner after.
pub(crate) struct NamespaceNames {
    prefix: String,
    dbus: fdo::DBusProxy<'static>,
    owners: NameOwnerChangedStream,
}

impl NamespaceNames {
    /// Subscribes to the changes of owners first, so a name that appears while the present ones are listed is not missed.
    pub(crate) async fn follow(connection: &Connection, prefix: &str) -> zbus::Result<NamespaceNames> {
        let dbus = fdo::DBusProxy::new(connection).await?;
        let owners = dbus.receive_name_owner_changed().await?;
        Ok(NamespaceNames {
            prefix: format!("{prefix}."),
            dbus,
            owners,
        })
    }

    /// The names in the namespace that have an owner now, each with its owner's unique name.
    pub(crate) async fn owned(&self) -> zbus::Result<Vec<(String, String)>> {
        let mut owned = Vec::new();
        for name in self.dbus.list_names().await? {
            if !name.starts_with(&self.prefix) {
                continue;
            }
            // A name that left between the two calls has no owner any more, and its change is in the stream.
            if let Ok(owner) = self.dbus.get_name_owner(name.inner().clone()).await {
                owned.push((name.to_string(), owner.to_string()));
            }
        }
        Ok(owned)
    }

    /// The next change of the owner of a name in the namespace; `None` when the stream ended.
    pub(crate) async fn next(&mut self) -> Option<NameChange> {
        loop {
            let signal = self.owners.next().await?;
            let Ok(args) = signal.args() else { continue };
            let name = args.name().as_str();
            if !name.starts_with(&self.prefix) {
                continue;
            }
            return Some(NameChange {
                name: name.to_owned(),
                old: args.old_owner().as_ref().map(ToString::to_string),
                new: args.new_owner().as_ref().map(ToString::to_string),
            });
        }
    }
}

/// How long a call on a service may take before it fails as a timeout.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// Bounds a call on a service: it fails as a timeout when the service does not answer within [`CALL_TIMEOUT`].
pub(crate) async fn within<T, E: Into<zbus::Error>>(call: impl Future<Output = Result<T, E>>) -> zbus::Result<T> {
    or(async { call.await.map_err(Into::into) }, async {
        Timer::after(CALL_TIMEOUT).await;
        Err(zbus::Error::InputOutput(Arc::new(io::Error::from(
            io::ErrorKind::TimedOut,
        ))))
    })
    .await
}

/// The code an operation fails with for the D-Bus error named `name`: the bus's own errors, and the ones the services role's agents
/// answer with (`org.gnoblin.Notifications1.Error.*`).
pub(crate) fn code_of(name: &str) -> &'static str {
    match name {
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner"
        | "org.freedesktop.DBus.Error.UnknownObject"
        | "org.gnoblin.Notifications1.Error.NotFound" => "not_found",
        "org.freedesktop.DBus.Error.UnknownMethod"
        | "org.freedesktop.DBus.Error.NotSupported"
        | "org.gnoblin.Notifications1.Error.Unsupported" => "unsupported",
        "org.freedesktop.DBus.Error.InvalidArgs" | "org.gnoblin.Notifications1.Error.InvalidArgs" => "invalid_argument",
        "org.freedesktop.DBus.Error.AccessDenied"
        | "org.gnoblin.Notifications1.Error.AccessDenied"
        | "org.gnoblin.Notifications1.Error.Disabled" => "denied",
        "org.freedesktop.DBus.Error.NoReply"
        | "org.freedesktop.DBus.Error.Timeout"
        | "org.freedesktop.DBus.Error.TimedOut" => "timed_out",
        "org.gnoblin.Notifications1.Error.Busy" => "busy",
        "org.gnoblin.Notifications1.Error.NotServing" => "invalid_state",
        _ => "unavailable",
    }
}

/// How a call on `name` (a player, an agent) failed, as an operation's failure: the code, and words that name it and give its own error.
pub(crate) fn failure(name: &str, error: &zbus::Error) -> (&'static str, String) {
    match error {
        zbus::Error::MethodError(error_name, description, _) => (
            code_of(error_name.as_str()),
            match description {
                Some(description) => format!("{name} answered {error_name}: {description}"),
                None => format!("{name} answered {error_name}"),
            },
        ),
        zbus::Error::InputOutput(error) if error.kind() == io::ErrorKind::TimedOut => (
            "timed_out",
            format!("{name} did not answer within {} seconds", CALL_TIMEOUT.as_secs()),
        ),
        error => ("unavailable", format!("the call to {name} failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_dbus_error_a_service_answers_maps_to_the_code_the_catalog_documents() {
        for (name, code) in [
            ("org.freedesktop.DBus.Error.ServiceUnknown", "not_found"),
            ("org.freedesktop.DBus.Error.NameHasNoOwner", "not_found"),
            ("org.freedesktop.DBus.Error.UnknownObject", "not_found"),
            ("org.freedesktop.DBus.Error.UnknownMethod", "unsupported"),
            ("org.freedesktop.DBus.Error.InvalidArgs", "invalid_argument"),
            ("org.freedesktop.DBus.Error.AccessDenied", "denied"),
            ("org.freedesktop.DBus.Error.NoReply", "timed_out"),
            ("org.gnoblin.Notifications1.Error.Busy", "busy"),
            ("org.gnoblin.Notifications1.Error.Disabled", "denied"),
            ("org.gnoblin.Notifications1.Error.AccessDenied", "denied"),
            ("org.gnoblin.Notifications1.Error.NotServing", "invalid_state"),
            ("org.gnoblin.Notifications1.Error.NotFound", "not_found"),
            ("org.gnoblin.Notifications1.Error.InvalidArgs", "invalid_argument"),
            ("org.gnoblin.Notifications1.Error.Unsupported", "unsupported"),
            ("org.example.Error.Anything", "unavailable"),
        ] {
            assert_eq!(code_of(name), code, "{name}");
        }
    }

    #[test]
    fn a_call_that_timed_out_fails_as_a_timeout_naming_the_service() {
        let timed_out = zbus::Error::InputOutput(Arc::new(io::Error::from(io::ErrorKind::TimedOut)));
        let (code, words) = failure("org.mpris.MediaPlayer2.vlc", &timed_out);
        assert_eq!(code, "timed_out");
        assert!(
            words.contains("org.mpris.MediaPlayer2.vlc") && words.contains("3 seconds"),
            "{words}"
        );
        let (code, words) = failure("p", &zbus::Error::Failure("boom".to_owned()));
        assert_eq!(code, "unavailable");
        assert!(words.contains("boom"), "{words}");
    }
}
