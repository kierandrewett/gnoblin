//! The permission store entry the portal frontend would share between every unidentified program.
//!
//! xdg-desktop-portal asks through `Access` before a non-interactive screenshot when the backend's `Screenshot` version is
//! 2 or more, and when the permission store has no answer for the caller it writes the user's answer there, under the
//! caller's app id (`get_permission` in `desktop-portal/screenshot.c`). An unsandboxed caller whose app id cannot be found
//! has the app id `""`, and every such program has it too, so one Allow would be a standing grant for all of them, and
//! one Deny a standing refusal.
//!
//! This backend serves version 1, so a frontend that reads the version asks nothing and stores nothing (gnoblin-n8te).
//! A frontend that does not read it takes version 2, asks, and writes. The backend's reply cannot stop that write: the
//! frontend stores `yes` for response 0 and `no` for any other. What the backend can do is the one thing the frontend
//! reads before it writes: an entry that says `ask` makes the frontend ask each time and store nothing. [`keep_asking`]
//! keeps the entry for `""` at `ask`, once at start and again whenever the store says the screenshot entry changed. The
//! answers of apps with an app id are their own and are never touched.
//!
//! The store belongs to whoever owns the bus, so this runs only when the guardian says the bus is this session's
//! ([`crate::serve::BUS_OWNED_ARGUMENT`]); a nested session on the host's bus, or a bus-activated backend, leaves the
//! host desktop's store as it is.
//!
//! An Allow writes nothing while the entry says `ask`, so with the entry in place from the start a second unidentified
//! request is asked again. The window left is after another program deletes or writes the entry: until the `Changed`
//! handler has written `ask` back (one bus round trip), the frontend may store an answer or grant from a `yes`. In a
//! Gnoblin session that grant still captures nothing on its own: this backend's `Screenshot` asks the user for every
//! request from a caller with no app id and never answers it from an earlier grant ([`crate::consent`]).

use std::collections::HashMap;

use futures_lite::StreamExt as _;
use zbus::Connection;
use zbus::proxy::CacheProperties;

use crate::log;

/// The permission store table the frontend keeps the Screenshot answer in.
pub const TABLE: &str = "screenshot";
/// The one resource in [`TABLE`].
pub const ID: &str = "screenshot";
/// The app id the frontend gives an unsandboxed caller it cannot identify.
pub const UNIDENTIFIED: &str = "";
/// The stored value that makes the frontend ask on every request and store nothing.
pub const ASK: &str = "ask";

/// `org.freedesktop.impl.portal.PermissionStore`, the members this module uses.
#[zbus::proxy(
    interface = "org.freedesktop.impl.portal.PermissionStore",
    default_service = "org.freedesktop.impl.portal.PermissionStore",
    default_path = "/org/freedesktop/impl/portal/PermissionStore"
)]
trait PermissionStore {
    /// Store `permissions` for `app` under `id` in `table`.
    fn set_permission(&self, table: &str, create: bool, id: &str, app: &str, permissions: &[&str]) -> zbus::Result<()>;

    /// A resource's entries changed; `permissions` is the whole of them.
    #[zbus(signal)]
    fn changed(
        &self,
        table: String,
        id: String,
        deleted: bool,
        data: zbus::OwnedVariant,
        permissions: HashMap<String, Vec<String>>,
    ) -> zbus::Result<()>;
}

/// Keep the unidentified caller's screenshot entry at [`ASK`] for as long as the bus lasts.
///
/// The watch starts before the first write, so a write the frontend makes in between is seen. A store that is not
/// installed is logged once; the watch stays, because the frontend can start one later and its first write is then
/// put back.
pub async fn keep_asking(connection: &Connection) {
    let store = match PermissionStoreProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await
    {
        Ok(store) => store,
        Err(error) => {
            log::warn!(%error, "the permission store cannot be reached; an unidentified caller's screenshot answer may be kept");
            return;
        }
    };
    let mut changes = match store.receive_changed_with_args(&[(0, TABLE), (1, ID)]).await {
        Ok(changes) => changes,
        Err(error) => {
            log::warn!(%error, "the permission store cannot be watched; an unidentified caller's screenshot answer may be kept");
            return;
        }
    };
    ask(&store).await;
    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else {
            continue;
        };
        if args.table() == TABLE && args.id() == ID && !asks(args.permissions()) {
            log::info!("the screenshot answer for unidentified callers was stored; it is set back to ask");
            ask(&store).await;
        }
    }
}

/// Whether the entries keep the unidentified caller at [`ASK`].
fn asks(permissions: &HashMap<String, Vec<String>>) -> bool {
    permissions
        .get(UNIDENTIFIED)
        .is_some_and(|stored| stored.len() == 1 && stored[0] == ASK)
}

/// Write [`ASK`] for the unidentified caller.
async fn ask(store: &PermissionStoreProxy<'_>) {
    if let Err(error) = store.set_permission(TABLE, true, ID, UNIDENTIFIED, &[ASK]).await {
        log::info!(%error, "the permission store did not take the unidentified caller's screenshot entry");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{ASK, UNIDENTIFIED, asks};

    #[test]
    fn only_a_lone_ask_for_the_unidentified_caller_is_left_alone() {
        let entries = |stored: &[&str]| {
            HashMap::from([(
                UNIDENTIFIED.to_owned(),
                stored.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>(),
            )])
        };
        assert!(asks(&entries(&[ASK])));
        assert!(!asks(&entries(&["yes"])));
        assert!(!asks(&entries(&["no"])));
        assert!(!asks(&entries(&[ASK, "yes"])));
        assert!(
            !asks(&HashMap::new()),
            "a deleted entry is a first request the frontend would store"
        );
        assert!(!asks(&HashMap::from([(
            "org.example.App".to_owned(),
            vec![ASK.to_owned()]
        )])));
    }
}
