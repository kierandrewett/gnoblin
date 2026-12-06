//! The keys while the switcher is open, read by an input filter on the compositor thread.
//!
//! The chord (Alt+Tab) is a claim the plugin hears on its own thread, one turn after the compositor routed it. Letting go of Alt
//! ends the switch, and that release is not part of the claim: it goes to the client that had the keyboard. So the filter watches
//! the modifier keys of every keyboard, in order with the chord, and tells the plugin thread when the chord's modifiers are let go.
//! The plugin reads the same record as it opens, so a switch whose Alt went up before the panel was made ends at once.
//!
//! While the switcher is open the filter also takes Escape (closes without switching), Return (switches now) and Left and Right
//! (move the choice) from the client.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gnoblin::hooks::{InputEvent, InputKind, Verdict};

use crate::config::Modifier;

/// The evdev codes of the modifier keys, each with its bit in [`Keys::held`].
const MODIFIER_CODES: [u32; 8] = [56, 100, 42, 54, 29, 97, 125, 126];

/// The evdev codes of the keys the filter takes while the switcher is open.
const ESCAPE: u32 = 1;
const RETURN: u32 = 28;
const KEYPAD_ENTER: u32 = 96;
const LEFT: u32 = 105;
const RIGHT: u32 = 106;

/// What the filter asks the plugin thread to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Focus and raise the chosen window and close.
    Commit,
    /// Close without switching.
    Cancel,
    /// Move the choice by this many places.
    Step(i32),
}

/// The bit of a modifier key's code, or `None` for another key.
fn bit(code: u32) -> Option<u32> {
    MODIFIER_CODES.iter().position(|known| *known == code).map(|at| 1 << at)
}

/// The record the filter and the plugin thread share.
pub(crate) struct Keys {
    /// Whether the switcher is open: the filter takes its keys and reports the modifiers' release only then.
    open: AtomicBool,
    /// The modifier keys held now, one bit per code of [`MODIFIER_CODES`].
    held: AtomicU32,
    /// For each modifier of the chord, the bits of its keys: the chord is held while each has a key down.
    chord: Vec<u32>,
}

impl Keys {
    /// The record for a chord holding `modifiers`.
    pub(crate) fn new(modifiers: &[Modifier]) -> Arc<Keys> {
        let chord = modifiers
            .iter()
            .filter(|modifier| modifiers.len() == 1 || **modifier != Modifier::Shift)
            .map(|modifier| {
                modifier
                    .codes()
                    .iter()
                    .filter_map(|code| bit(*code))
                    .fold(0, |all, one| all | one)
            })
            .collect();
        Arc::new(Keys {
            open: AtomicBool::new(false),
            held: AtomicU32::new(0),
            chord,
        })
    }

    /// Whether every modifier of the chord has a key down in `held`. A chord with no modifier is never let go: Return or Escape
    /// ends its switch.
    fn chord_held(&self, held: u32) -> bool {
        self.chord.iter().all(|keys| held & keys != 0)
    }

    /// Whether the chord with no modifier: its switch never ends by a release.
    pub(crate) fn has_modifiers(&self) -> bool {
        !self.chord.is_empty()
    }

    /// Marks the switcher open, and answers whether the chord is still held. When it is not, the user let go before the panel was
    /// there: the caller switches at once. The filter, which clears the bit first and then reads `open`, and this, which sets `open`
    /// and then reads the bits, cannot both miss the release.
    pub(crate) fn open(&self) -> bool {
        self.open.store(true, Ordering::SeqCst);
        !self.has_modifiers() || self.chord_held(self.held.load(Ordering::SeqCst))
    }

    /// Whether the chord's modifiers are held now.
    pub(crate) fn still_held(&self) -> bool {
        !self.has_modifiers() || self.chord_held(self.held.load(Ordering::SeqCst))
    }

    /// Marks the switcher closed.
    pub(crate) fn close(&self) {
        self.open.store(false, Ordering::SeqCst);
    }

    /// The filter: records each modifier key, reports the chord's release while open, and takes the switcher's own keys then.
    /// Returns the verdict and what to ask of the plugin thread.
    pub(crate) fn filter(&self, event: &InputEvent<'_>) -> (Verdict, Option<Action>) {
        if event.kind != InputKind::Key {
            return (Verdict::Pass, None);
        }
        let pressed = event.pressed();
        if let Some(bit) = bit(event.code) {
            let held = if pressed {
                self.held.fetch_or(bit, Ordering::SeqCst) | bit
            } else {
                self.held.fetch_and(!bit, Ordering::SeqCst) & !bit
            };
            if !pressed && self.has_modifiers() && !self.chord_held(held) && self.open.swap(false, Ordering::SeqCst) {
                return (Verdict::Pass, Some(Action::Commit));
            }
            return (Verdict::Pass, None);
        }
        if !self.open.load(Ordering::SeqCst) {
            return (Verdict::Pass, None);
        }
        let action = match event.code {
            ESCAPE => Action::Cancel,
            RETURN | KEYPAD_ENTER => Action::Commit,
            LEFT => Action::Step(-1),
            RIGHT => Action::Step(1),
            _ => return (Verdict::Pass, None),
        };
        // The release of a key whose press the filter took is taken too, so the client hears neither.
        (Verdict::Drop, pressed.then_some(action))
    }
}

/// The place `delta` steps from `index` among `count`, wrapping at both ends.
pub(crate) fn step(index: usize, count: usize, delta: i32) -> usize {
    if count == 0 {
        return 0;
    }
    let count = count as i64;
    (index as i64 + i64::from(delta)).rem_euclid(count) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: u32, pressed: bool) -> InputEvent<'static> {
        InputEvent::key(code, pressed)
    }

    #[test]
    fn letting_go_of_alt_while_open_switches_once() {
        let keys = Keys::new(&[Modifier::Alt]);
        assert_eq!(keys.filter(&key(56, true)), (Verdict::Pass, None));
        assert!(keys.open(), "Alt is held as the switcher opens");
        assert_eq!(
            keys.filter(&key(15, true)),
            (Verdict::Pass, None),
            "Tab is the claim's, not the filter's"
        );
        assert_eq!(keys.filter(&key(56, false)), (Verdict::Pass, Some(Action::Commit)));
        assert_eq!(
            keys.filter(&key(56, false)),
            (Verdict::Pass, None),
            "the switch ends once"
        );
    }

    #[test]
    fn alt_let_go_before_the_switcher_opens_switches_at_once() {
        let keys = Keys::new(&[Modifier::Alt]);
        keys.filter(&key(100, true));
        keys.filter(&key(100, false));
        assert!(!keys.open(), "the caller switches at once");
    }

    #[test]
    fn either_alt_key_holds_the_chord_and_shift_does_not_end_it() {
        let keys = Keys::new(&[Modifier::Alt, Modifier::Shift]);
        keys.filter(&key(56, true));
        keys.filter(&key(42, true));
        assert!(keys.open());
        keys.filter(&key(100, true));
        assert_eq!(keys.filter(&key(42, false)).1, None, "letting go of Shift goes on");
        assert_eq!(keys.filter(&key(56, false)).1, None, "the right Alt is still down");
        assert_eq!(keys.filter(&key(100, false)).1, Some(Action::Commit));
    }

    #[test]
    fn the_switchers_own_keys_are_taken_only_while_open() {
        let keys = Keys::new(&[Modifier::Alt]);
        assert_eq!(keys.filter(&key(ESCAPE, true)), (Verdict::Pass, None));
        keys.filter(&key(56, true));
        keys.open();
        assert_eq!(keys.filter(&key(ESCAPE, true)), (Verdict::Drop, Some(Action::Cancel)));
        assert_eq!(keys.filter(&key(ESCAPE, false)), (Verdict::Drop, None));
        assert_eq!(keys.filter(&key(LEFT, true)), (Verdict::Drop, Some(Action::Step(-1))));
        assert_eq!(keys.filter(&key(RETURN, true)), (Verdict::Drop, Some(Action::Commit)));
        assert_eq!(
            keys.filter(&key(30, true)),
            (Verdict::Pass, None),
            "another key reaches the client"
        );
    }

    #[test]
    fn a_chord_with_no_modifier_never_ends_by_a_release() {
        let keys = Keys::new(&[]);
        assert!(keys.open());
        assert_eq!(keys.filter(&key(56, false)).1, None);
        assert_eq!(keys.filter(&key(RETURN, true)).1, Some(Action::Commit));
    }

    #[test]
    fn a_step_wraps_at_both_ends() {
        assert_eq!(step(0, 3, -1), 2);
        assert_eq!(step(2, 3, 1), 0);
        assert_eq!(step(1, 3, 1), 2);
        assert_eq!(step(0, 0, 1), 0);
    }
}
