//! A read-only copy of the seat's input for the plugin (`Seat.observe`).
//!
//! An observation takes nothing: the input still goes where it would have gone (a client, a grab, a claim, a binding),
//! and the seat node also hears it as `observed_*` events. Keys are observed as the layout resolves them, with no name or
//! text while the session is not unlocked, so a plugin cannot read a passphrase typed into a lock screen. The pointer's
//! motion is coalesced to its last place in each frame and the wheel's turns in a frame are summed, so an observer costs
//! one event per frame at most for each.

use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::TreeCall;
use gnoblin_types::{Keysym, NodeId};

use crate::log;
use crate::state::State;
use crate::tree_frame::{ObservedInput, TouchStep};

/// What an observation hears.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ObserveKinds {
    pub(crate) keys: bool,
    pub(crate) buttons: bool,
    pub(crate) motion: bool,
    pub(crate) scroll: bool,
    pub(crate) touch: bool,
}

/// The kinds a call's text names: one or more of `keys`, `buttons`, `motion`, `scroll` and `touch` joined by `+`.
fn parse_kinds(text: &str) -> Option<ObserveKinds> {
    let mut kinds = ObserveKinds::default();
    for word in text.split('+') {
        match word {
            "keys" => kinds.keys = true,
            "buttons" => kinds.buttons = true,
            "motion" => kinds.motion = true,
            "scroll" => kinds.scroll = true,
            "touch" => kinds.touch = true,
            _ => return None,
        }
    }
    Some(kinds)
}

/// One observation the plugin made: the seat that hears it, its id and what it hears.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SeatObserver {
    seat: NodeId,
    id: i64,
    kinds: ObserveKinds,
}

/// The plugin's observations, in the order they were made.
#[derive(Debug, Default)]
pub(crate) struct SeatObservers {
    held: Vec<SeatObserver>,
}

impl SeatObservers {
    /// Ends the observation `id` of `seat`, if it is one.
    pub(crate) fn unclaim(&mut self, seat: NodeId, id: i64) {
        self.held.retain(|held| held.seat != seat || held.id != id);
    }

    /// Ends every observation made on a seat `released` names.
    pub(crate) fn release_where(&mut self, released: impl Fn(NodeId) -> bool) {
        self.held.retain(|held| !released(held.seat));
    }

    /// The seats that hear `wanted`, one each.
    fn seats(&self, wanted: impl Fn(ObserveKinds) -> bool) -> Vec<NodeId> {
        let mut seats: Vec<NodeId> = self
            .held
            .iter()
            .filter(|held| wanted(held.kinds))
            .map(|held| held.seat)
            .collect();
        seats.sort();
        seats.dedup();
        seats
    }
}

impl State {
    /// Applies one seat `observe` call: on the main seat, from the plugin host, the seat hears the kinds the call's text
    /// names from now on; anything else is refused and logged. An observation with an id already held replaces it.
    pub(crate) fn begin_observe(&mut self, call: &TreeCall, id: i64) {
        let Some(kinds) = parse_kinds(call.text.expose()) else {
            log::warn!(
                area = "observe",
                observation = id,
                "a seat observation's kinds are not keys, buttons, motion, scroll or touch, or several of them joined by +"
            );
            return;
        };
        let refusal = if self.composer.main_seat_node() != Some(call.node) {
            Some("not the main seat")
        } else if !self.composer.holder_attached() {
            Some("no plugin host holds the tree")
        } else {
            None
        };
        if let Some(reason) = refusal {
            log::warn!(
                area = "observe",
                observation = id,
                reason = reason,
                "a seat observation is refused"
            );
            return;
        }
        self.seat_observers.unclaim(call.node, id);
        self.seat_observers.held.push(SeatObserver {
            seat: call.node,
            id,
            kinds,
        });
    }

    /// Tells the observers of keys of one key edge: `symbol` as the layout resolved it, or nothing of the key while the
    /// session is not unlocked or the edge has no symbol.
    pub(crate) fn observe_key(&mut self, pressed: bool, symbol: u32) {
        let seats = self.seat_observers.seats(|kinds| kinds.keys);
        if seats.is_empty() {
            return;
        }
        let keysym = (self.lock.state() == LockState::Unlocked && symbol != 0).then(|| Keysym::new(symbol));
        for seat in seats {
            self.tree.observe(seat, ObservedInput::Key { pressed, keysym });
        }
    }

    /// Tells the observers of buttons of one button edge, at the pointer's place.
    pub(crate) fn observe_button(&mut self, button: u32, pressed: bool) {
        let (x, y) = (self.pointer_position.x, self.pointer_position.y);
        for seat in self.seat_observers.seats(|kinds| kinds.buttons) {
            self.tree.observe(seat, ObservedInput::Button { button, pressed, x, y });
        }
    }

    /// Tells the observers of motion where the pointer is now; the frame keeps only the last place.
    pub(crate) fn observe_motion(&mut self, x: f64, y: f64) {
        for seat in self.seat_observers.seats(|kinds| kinds.motion) {
            self.tree.observe(seat, ObservedInput::Motion { x, y });
        }
    }

    /// Tells the observers of the wheel of one turn, in pixels; the frame sums the turns.
    pub(crate) fn observe_scroll(&mut self, dx: f64, dy: f64) {
        let (x, y) = (self.pointer_position.x, self.pointer_position.y);
        for seat in self.seat_observers.seats(|kinds| kinds.scroll) {
            self.tree.observe(seat, ObservedInput::Scroll { x, y, dx, dy });
        }
    }

    /// Tells the observers of touch of one touch point's event, in global logical coordinates.
    pub(crate) fn observe_touch(&mut self, step: TouchStep, slot: u32, x: f64, y: f64) {
        for seat in self.seat_observers.seats(|kinds| kinds.touch) {
            self.tree.observe(seat, ObservedInput::Touch { step, slot, x, y });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_are_words_joined_by_plus_and_an_unknown_word_names_none() {
        assert_eq!(
            parse_kinds("keys+scroll"),
            Some(ObserveKinds {
                keys: true,
                scroll: true,
                ..ObserveKinds::default()
            })
        );
        assert_eq!(
            parse_kinds("touch"),
            Some(ObserveKinds {
                touch: true,
                ..ObserveKinds::default()
            })
        );
        assert_eq!(parse_kinds("keys+mouse"), None);
        assert_eq!(parse_kinds(""), None);
    }
}
