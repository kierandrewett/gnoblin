//! Detects xdg-shell clients that have stopped answering pings.
//!
//! The compositor pings each client that owns a mapped toplevel every half of the
//! check-alive timeout. A client that has left a ping unanswered for the whole
//! timeout is unresponsive, and every window it owns reports that until it pongs.
//! A timeout of zero turns the pings off, so no client is ever marked.

use std::time::Duration;

use gnoblin_types::Tick;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::shell::xdg::{ShellClient, ToplevelSurface};

/// One client the pings are tracked for.
struct Tracked {
    id: ClientId,
    /// When the outstanding ping was sent, if one is outstanding.
    pending_since: Option<Tick>,
    /// When the last ping was sent, which paces the next one.
    last_ping: Option<Tick>,
    /// Whether the client has missed its timeout.
    unresponsive: bool,
}

/// The liveness state for every xdg-shell client.
pub(crate) struct Liveness {
    /// The check-alive timeout in milliseconds; zero disables the pings.
    timeout_ms: u64,
    tracked: Vec<Tracked>,
}

impl Liveness {
    /// Creates the tracker for `timeout`. A zero timeout disables the pings.
    pub(crate) fn new(timeout: Duration) -> Self {
        Self {
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            tracked: Vec::new(),
        }
    }

    /// Changes the timeout for the pings from now on. Zero disables them, which the next poll
    /// answers by clearing every client's unresponsive mark.
    pub(crate) fn set_timeout(&mut self, timeout: Duration) {
        self.timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    }

    /// Whether the client `id` has missed its timeout.
    pub(crate) fn is_unresponsive(&self, id: &ClientId) -> bool {
        self.tracked
            .iter()
            .any(|tracked| tracked.unresponsive && tracked.id == *id)
    }

    /// Advances the pings to `now` for the clients that own mapped toplevels.
    ///
    /// Returns whether any client's unresponsive state changed, so the caller knows
    /// to publish the window state.
    pub(crate) fn poll(&mut self, now: Tick, clients: &[(ClientId, ShellClient)]) -> bool {
        if self.timeout_ms == 0 {
            let changed = self.tracked.iter().any(|tracked| tracked.unresponsive);
            self.tracked.clear();
            return changed;
        }
        self.tracked
            .retain(|tracked| clients.iter().any(|(id, _)| *id == tracked.id));
        for (id, _) in clients {
            if self.tracked.iter().all(|tracked| tracked.id != *id) {
                self.tracked.push(Tracked {
                    id: id.clone(),
                    pending_since: None,
                    last_ping: None,
                    unresponsive: false,
                });
            }
        }
        let mut changed = false;
        let half = self.timeout_ms / 2;
        for (id, client) in clients {
            let Some(tracked) = self.tracked.iter_mut().find(|tracked| tracked.id == *id) else {
                continue;
            };
            if tracked.pending_since.is_none()
                && tracked.last_ping.is_none_or(|sent| now.since(sent) >= half)
                && client.send_ping(SERIAL_COUNTER.next_serial()).is_ok()
            {
                tracked.pending_since = Some(now);
                tracked.last_ping = Some(now);
            }
            if let Some(sent) = tracked.pending_since
                && !tracked.unresponsive
                && now.since(sent) >= self.timeout_ms
            {
                tracked.unresponsive = true;
                changed = true;
            }
        }
        changed
    }

    /// Records a pong from the client `id`, which clears its outstanding ping.
    ///
    /// Returns whether the client had been unresponsive, so the caller knows to
    /// publish the window state.
    pub(crate) fn pong(&mut self, id: &ClientId) -> bool {
        let Some(tracked) = self.tracked.iter_mut().find(|tracked| tracked.id == *id) else {
            return false;
        };
        tracked.pending_since = None;
        std::mem::replace(&mut tracked.unresponsive, false)
    }

    /// How many milliseconds from `now` until the pings next change anything on their own: the next ping a client is
    /// owed, or the moment a client that has not answered one is marked unresponsive. `None` when nothing is waiting
    /// for time: the pings are off, no client is tracked, or every client that has not answered is marked already, so
    /// only a pong (a request, which wakes the loop) ends the wait. A ping that is owed now and was not sent (the client
    /// is going away) is not waited for either; the connection's end wakes the loop. The answer is never zero, so a
    /// loop that sleeps for it does not spin.
    pub(crate) fn next_deadline(&self, now: Tick) -> Option<u64> {
        if self.timeout_ms == 0 {
            return None;
        }
        let half = self.timeout_ms / 2;
        self.tracked
            .iter()
            .filter_map(|tracked| {
                let (sent, wait) = match (tracked.pending_since, tracked.last_ping) {
                    (Some(sent), _) if !tracked.unresponsive => (sent, self.timeout_ms),
                    (None, Some(sent)) => (sent, half),
                    _ => return None,
                };
                Some(wait.saturating_sub(now.since(sent))).filter(|left| *left > 0)
            })
            .min()
    }
}

/// The wayland client that owns `surface`, which keys its liveness entry.
pub(crate) fn owner(surface: &ToplevelSurface) -> Option<ClientId> {
    surface.wl_surface().client().map(|client| client.id())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use smithay::reexports::wayland_server::Display;
    use smithay::reexports::wayland_server::backend::ClientData;

    use super::*;

    struct Data;
    impl ClientData for Data {}

    /// A real connection's id, which is all the tracker keys its entries by.
    fn a_client() -> (Display<()>, ClientId, UnixStream) {
        let display: Display<()> = Display::new().expect("a display");
        let (server_end, peer) = UnixStream::pair().expect("a socket pair");
        let mut handle = display.handle();
        let client = handle.insert_client(server_end, Arc::new(Data)).expect("a client");
        (display, client.id(), peer)
    }

    fn tracked(id: &ClientId, pending_since: Option<u64>, last_ping: Option<u64>, unresponsive: bool) -> Tracked {
        Tracked {
            id: id.clone(),
            pending_since: pending_since.map(Tick::new),
            last_ping: last_ping.map(Tick::new),
            unresponsive,
        }
    }

    fn liveness_of(timeout_ms: u64, tracked: Vec<Tracked>) -> Liveness {
        Liveness { timeout_ms, tracked }
    }

    #[test]
    fn a_session_with_no_client_to_ping_waits_for_no_time() {
        assert_eq!(liveness_of(5_000, Vec::new()).next_deadline(Tick::new(900)), None);
    }

    #[test]
    fn pings_that_are_off_wait_for_no_time() {
        let (_display, id, _peer) = a_client();
        let liveness = liveness_of(0, vec![tracked(&id, Some(0), Some(0), false)]);
        assert_eq!(liveness.next_deadline(Tick::new(10)), None);
    }

    /// A client that answered is pinged again half a timeout after the last ping.
    #[test]
    fn the_next_ping_of_a_client_that_answered_is_half_a_timeout_after_the_last() {
        let (_display, id, _peer) = a_client();
        let liveness = liveness_of(5_000, vec![tracked(&id, None, Some(1_000), false)]);
        assert_eq!(liveness.next_deadline(Tick::new(1_000)), Some(2_500));
        assert_eq!(liveness.next_deadline(Tick::new(2_400)), Some(1_100));
    }

    /// A client with a ping out is marked unresponsive a whole timeout after it, whatever the next ping would be.
    #[test]
    fn a_client_with_a_ping_out_is_waited_for_until_its_timeout() {
        let (_display, id, _peer) = a_client();
        let liveness = liveness_of(5_000, vec![tracked(&id, Some(1_000), Some(1_000), false)]);
        assert_eq!(liveness.next_deadline(Tick::new(1_000)), Some(5_000));
        assert_eq!(liveness.next_deadline(Tick::new(5_500)), Some(500));
    }

    /// Only a pong ends the wait of a client that is marked: the pong is a request, and it wakes the loop.
    #[test]
    fn a_client_that_is_marked_unresponsive_is_waited_for_no_longer() {
        let (_display, id, _peer) = a_client();
        let liveness = liveness_of(5_000, vec![tracked(&id, Some(0), Some(0), true)]);
        assert_eq!(liveness.next_deadline(Tick::new(9_000)), None);
    }

    /// A ping that is owed and was not sent is not waited for, or the loop would spin until the client's end arrives.
    #[test]
    fn a_ping_that_is_owed_and_was_not_sent_is_not_waited_for() {
        let (_display, id, _peer) = a_client();
        let liveness = liveness_of(5_000, vec![tracked(&id, None, Some(0), false)]);
        assert_eq!(liveness.next_deadline(Tick::new(2_500)), None);
        assert_eq!(liveness.next_deadline(Tick::new(9_000)), None);
    }

    #[test]
    fn the_earliest_of_several_clients_is_waited_for() {
        let (_display, first, _peer) = a_client();
        let (_second_display, second, _second_peer) = a_client();
        let liveness = liveness_of(
            5_000,
            vec![
                tracked(&first, None, Some(0), false),
                tracked(&second, None, Some(1_000), false),
            ],
        );
        assert_eq!(liveness.next_deadline(Tick::new(2_000)), Some(500));
    }
}
