//! Opaque identities for windows, outputs, workspaces, objects and everything a
//! caller hands in.
//!
//! Every identity is a plain [`u64`] token with a type name around it, so an
//! object id cannot be passed where an operation id belongs. The width is 64
//! bits for all of them because the object graph allocates unbounded counters
//! and an engine crate must be able to hold one without narrowing it; a backend
//! that numbers outputs from zero widens trivially, where the reverse would
//! silently truncate a graph counter.
//!
//! The caller owns the token: the compositor never invents identity, it only
//! refuses a duplicate. That is what keeps policy code free of a slab index, a
//! protocol object id or a connector name.

use std::fmt;

/// Declares one opaque identity type around a `u64`.
macro_rules! identity {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u64);

        impl $name {
            /// Wraps a token the caller supplied or the graph allocated.
            #[must_use]
            pub const fn new(raw: u64) -> Self {
                Self(raw)
            }

            /// The raw token, for a wire decoder, a log line or a test.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, concat!(stringify!($name), "({})"), self.0)
            }
        }
    };
}

identity! {
    /// One managed toplevel, popup host or dialog.
    WindowId
}

identity! {
    /// One connected output, as the backend names it.
    OutputId
}

identity! {
    /// One workspace: a stable name for a position in the declared list.
    ///
    /// Positions change when workspaces are added, removed or reordered. The id
    /// does not, which is what makes it safe for rules and for remembering where
    /// a window belongs.
    WorkspaceId
}

identity! {
    /// The compositor's identity for one live object in the graph.
    ObjectId
}

identity! {
    /// One method call, from its reply until its single completion.
    OperationId
}

identity! {
    /// One offered request, from [`crate::Tick`] it was offered until its single
    /// finished outcome.
    RequestId
}

identity! {
    /// One subscription to the graph's observation stream.
    SubscriptionId
}

identity! {
    /// One connection's identity, as the request broker records it.
    ///
    /// The compositor assigns it per connection, so a request has exactly one
    /// owner and a claimant cannot choose who it claims to be.
    OwnerId
}

identity! {
    /// One client connection, as the compositor numbers it.
    ///
    /// A connection, not a process: it is what input is routed to, what can be
    /// observed going away and what can be closed, and a forked child never
    /// shares one. Authority decides who may act per connection and the locker
    /// covers and embargoes a connection, so both name the same value.
    ClientId
}

identity! {
    /// One input device, as the backend numbers it.
    ///
    /// The backend allocates it when the device arrives and never reuses it, so a press
    /// or a gesture that names a removed device cannot resolve to a later one. Zero is
    /// [`DeviceId::VIRTUAL`]: input that did not come from a device the backend announced
    /// (a virtual keyboard, a remote-input client, a nested session, a test).
    DeviceId
}

impl DeviceId {
    /// The identity of input that no announced device produced. A backend starts its own
    /// numbers at one.
    pub const VIRTUAL: Self = Self::new(0);
}

impl WindowId {
    /// The identifier a window is published under: the `ext_foreign_toplevel_list_v1` identifier and the tree's `window`
    /// node's `toplevel_id`, `gnoblin-` and the window's sixteen hex digits.
    ///
    /// Derived from the window identity rather than random: a plugin that reconnects sees the same key for the same window,
    /// which is what makes it useful as a map key, and a test can predict it. Sixteen hex digits keep it inside the
    /// protocol's 32-character printable-ascii limit.
    #[must_use]
    pub fn toplevel_identifier(self) -> String {
        format!("gnoblin-{:016x}", self.get())
    }

    /// The window a published [`WindowId::toplevel_identifier`] names, or `None` for text this session did not publish:
    /// the wrong prefix, or digits that are not hexadecimal.
    #[must_use]
    pub fn from_toplevel_identifier(identifier: &str) -> Option<Self> {
        let digits = identifier.strip_prefix("gnoblin-")?;
        u64::from_str_radix(digits, 16).ok().map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::WindowId;

    #[test]
    fn a_windows_identifier_is_sixteen_hex_digits_after_the_prefix() {
        assert_eq!(WindowId::new(42).toplevel_identifier(), "gnoblin-000000000000002a");
        assert_eq!(
            WindowId::new(u64::MAX).toplevel_identifier(),
            "gnoblin-ffffffffffffffff"
        );
    }

    #[test]
    fn an_identifier_names_the_window_it_was_made_from() {
        for raw in [0, 1, 42, u64::MAX] {
            let window = WindowId::new(raw);
            assert_eq!(
                WindowId::from_toplevel_identifier(&window.toplevel_identifier()),
                Some(window)
            );
        }
    }

    #[test]
    fn text_that_was_not_published_names_no_window() {
        assert_eq!(WindowId::from_toplevel_identifier("other-000000000000002a"), None);
        assert_eq!(WindowId::from_toplevel_identifier("gnoblin-not-hex"), None);
        assert_eq!(WindowId::from_toplevel_identifier(""), None);
    }
}
