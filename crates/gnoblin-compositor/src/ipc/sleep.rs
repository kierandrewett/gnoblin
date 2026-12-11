//! The sleep gate: when the session may sleep after logind said it is about to.
//!
//! logind waits for every delay inhibitor before it suspends, for at most its `InhibitDelayMaxSec`. The services role holds
//! one and relays `PrepareForSleep` to this process as `session.relay_sleep`. Which plugin locks, and whether one does, is
//! the plugins' choice (the bundled `idle` plugin's `lock-before-sleep`): this gate only decides when the relayed call's
//! operation finishes, and the services role releases logind's inhibitor then.
//!
//! The operation of `relay_sleep(true)` finishes once both hold:
//!
//! - no connection holds a sleep delay (`session.delay_sleep`). A plugin that will lock before the machine sleeps holds
//!   one before the sleep is announced and releases it once its lock is under way, so "nobody holds a delay" is "no plugin
//!   wants anything done first", and the machine is not held for nothing;
//! - the lock is not between states (`covering`): a lock that is going up is waited for until every output presented the
//!   cover (`locked`), the same condition as `ext-session-lock-v1`'s `locked`.
//!
//! The services role bounds the wait by logind's delay, so a plugin that hangs or a cover that is never presented holds the
//! sleep no longer than logind allows, and the machine then sleeps unlocked.
//!
//! # Failure modes first
//!
//! 1. **Nobody delays the sleep** (no `idle` plugin, or `lock-before-sleep false`): the wait finishes in the call that
//!    started it: `tests::a_sleep_nobody_delays_is_ready_at_once`.
//! 2. **A delay is held**: the wait stands until it is released, and a release while a lock is going up still waits for the
//!    cover: `tests::a_held_delay_holds_the_sleep_until_it_is_released`,
//!    `tests::a_lock_going_up_holds_the_sleep_until_it_is_locked`.
//! 3. **The connection that held a delay ends**: its delays end with it, so a crashed plugin host cannot hold the sleep:
//!    `tests::a_departed_connection_releases_its_delays`.
//! 4. **Two connections use one holder name**: each holds its own, and releases only its own:
//!    `tests::a_holder_name_is_scoped_to_its_connection`.
//! 5. **A delay past the cap**: refused, and the ones that stand are kept: `tests::the_delay_past_the_cap_is_refused`.
//! 6. **A second sleep is announced, or the machine wakes, while a wait is open**: the open wait is handed back to be
//!    finished, so no operation is left pending: `tests::a_new_sleep_or_a_wake_hands_back_the_open_wait`.
//! 7. **The session is already locked**: the wait finishes at once when no delay stands:
//!    `tests::a_locked_session_is_ready_at_once`.

use std::collections::BTreeSet;

use gnoblin_model::Operation;
use gnoblin_types::ClientId;
use gnoblin_wayland::LockState;

/// The most sleep delays the session keeps across all connections.
pub(crate) const MAX_SLEEP_DELAYS: usize = 64;

/// A delay past [`MAX_SLEEP_DELAYS`]: it was not recorded.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooManyDelays;

/// The sleep delays the connections hold, and the `relay_sleep(true)` operation that waits for them.
#[derive(Debug, Default)]
pub(crate) struct SleepGate {
    /// Each delay, by the connection that holds it and the name it chose.
    delays: BTreeSet<(ClientId, String)>,
    /// The operation of the announced sleep, while it has not finished.
    waiting: Option<Operation>,
}

impl SleepGate {
    /// Records `holder`'s delay for `client`. Delaying again under a held name changes nothing.
    pub(crate) fn delay(&mut self, client: ClientId, holder: &str) -> Result<(), TooManyDelays> {
        let key = (client, holder.to_owned());
        if self.delays.contains(&key) {
            return Ok(());
        }
        if self.delays.len() >= MAX_SLEEP_DELAYS {
            return Err(TooManyDelays);
        }
        self.delays.insert(key);
        Ok(())
    }

    /// Releases `client`'s delay `holder`. A name the connection holds nothing under changes nothing.
    pub(crate) fn undelay(&mut self, client: ClientId, holder: &str) {
        self.delays.remove(&(client, holder.to_owned()));
    }

    /// Releases every delay `client` holds: its connection ended.
    pub(crate) fn departed(&mut self, client: ClientId) {
        self.delays.retain(|(holder, _)| *holder != client);
    }

    /// Starts waiting on `operation` for an announced sleep. A wait that was still open is handed back, for the caller to
    /// finish: logind announced a new sleep, so the old one is over.
    pub(crate) fn wait(&mut self, operation: Operation) -> Option<Operation> {
        self.waiting.replace(operation)
    }

    /// Ends the wait: the machine woke, or the sleep did not happen. The open wait is handed back, for the caller to finish.
    pub(crate) fn end(&mut self) -> Option<Operation> {
        self.waiting.take()
    }

    /// The open wait, taken, when the session may sleep now with the lock in `lock` (`None` before any lock state was
    /// published, which is unlocked).
    pub(crate) fn ready(&mut self, lock: Option<LockState>) -> Option<Operation> {
        let between = matches!(lock, Some(LockState::Locking | LockState::Unlocking));
        if self.delays.is_empty() && !between {
            self.waiting.take()
        } else {
            None
        }
    }

    /// The names of the delays that stand, for a log that says what held a sleep.
    pub(crate) fn holders(&self) -> Vec<&str> {
        self.delays.iter().map(|(_, holder)| holder.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_types::{ObjectId, OperationId};

    use super::*;

    const PLUGINS: ClientId = ClientId::new(3);
    const OTHER: ClientId = ClientId::new(4);

    fn operation(id: u64) -> Operation {
        Operation::new(OperationId::new(id), ObjectId::new(1))
    }

    #[test]
    fn a_sleep_nobody_delays_is_ready_at_once() {
        let mut gate = SleepGate::default();
        assert_eq!(gate.wait(operation(1)), None);
        assert_eq!(gate.ready(Some(LockState::Unlocked)), Some(operation(1)));
        assert_eq!(gate.ready(Some(LockState::Unlocked)), None, "a wait finishes once");
    }

    #[test]
    fn a_held_delay_holds_the_sleep_until_it_is_released() {
        let mut gate = SleepGate::default();
        gate.delay(PLUGINS, "idle").expect("the delay is recorded");
        gate.wait(operation(1));
        assert_eq!(gate.ready(Some(LockState::Unlocked)), None);
        assert_eq!(gate.holders(), ["idle"]);
        gate.undelay(PLUGINS, "idle");
        assert_eq!(gate.ready(Some(LockState::Unlocked)), Some(operation(1)));
    }

    #[test]
    fn a_lock_going_up_holds_the_sleep_until_it_is_locked() {
        let mut gate = SleepGate::default();
        gate.wait(operation(1));
        assert_eq!(gate.ready(Some(LockState::Locking)), None);
        assert_eq!(gate.ready(Some(LockState::Unlocking)), None);
        assert_eq!(gate.ready(Some(LockState::Locked)), Some(operation(1)));
    }

    #[test]
    fn a_locked_session_is_ready_at_once() {
        for lock in [LockState::Locked, LockState::CoverFailed] {
            let mut gate = SleepGate::default();
            gate.wait(operation(1));
            assert_eq!(gate.ready(Some(lock)), Some(operation(1)), "{lock:?}");
        }
    }

    #[test]
    fn a_departed_connection_releases_its_delays() {
        let mut gate = SleepGate::default();
        gate.delay(PLUGINS, "idle").expect("the delay is recorded");
        gate.delay(PLUGINS, "media").expect("the delay is recorded");
        gate.wait(operation(1));
        gate.departed(PLUGINS);
        assert_eq!(gate.ready(None), Some(operation(1)));
    }

    #[test]
    fn a_holder_name_is_scoped_to_its_connection() {
        let mut gate = SleepGate::default();
        gate.delay(PLUGINS, "idle").expect("the delay is recorded");
        gate.delay(OTHER, "idle").expect("the delay is recorded");
        gate.undelay(OTHER, "idle");
        gate.wait(operation(1));
        assert_eq!(gate.ready(None), None, "another connection released only its own");
        gate.undelay(PLUGINS, "idle");
        assert_eq!(gate.ready(None), Some(operation(1)));
    }

    #[test]
    fn the_delay_past_the_cap_is_refused() {
        let mut gate = SleepGate::default();
        for index in 0..MAX_SLEEP_DELAYS {
            gate.delay(PLUGINS, &format!("holder {index}")).expect("under the cap");
        }
        assert_eq!(gate.delay(OTHER, "one more"), Err(TooManyDelays));
        assert_eq!(
            gate.delay(PLUGINS, "holder 0"),
            Ok(()),
            "a held name is not a new delay"
        );
        assert_eq!(gate.holders().len(), MAX_SLEEP_DELAYS);
    }

    #[test]
    fn a_new_sleep_or_a_wake_hands_back_the_open_wait() {
        let mut gate = SleepGate::default();
        gate.delay(PLUGINS, "idle").expect("the delay is recorded");
        assert_eq!(gate.wait(operation(1)), None);
        assert_eq!(gate.wait(operation(2)), Some(operation(1)));
        assert_eq!(gate.end(), Some(operation(2)));
        assert_eq!(gate.end(), None);
        assert_eq!(gate.ready(None), None, "nothing waits after the wake");
    }
}
