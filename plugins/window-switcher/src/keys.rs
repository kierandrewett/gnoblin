//! The keys while the switcher is open, read by an input filter on the compositor thread.
//!
//! The chord (Alt+Tab) is a claim the plugin hears on its own thread, one turn after the compositor routed it. Letting go of Alt
//! ends the switch, and that release is not part of the claim: it goes to the client that had the keyboard. So the filter watches
//! the modifier keys of every keyboard, in order with the chord, and tells the plugin thread when the chord's modifiers are let go.
//! The plugin reads the same record as it opens, so a switch whose Alt went up before the panel was made ends at once.
//!
//! A key is known by its keysym, what the keymap makes it, and not by its code: a layout that moves Alt or Super to another key
//! (`altwin:swap_alt_win`, `caps:super`) and a virtual keyboard with its own keymap hold the chord with the keys they name.
//!
//! While the switcher is open the filter also takes Escape (closes without switching), Return (switches now) and Left and Right
//! (move the choice) from the client.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gnoblin::hooks::{InputEvent, InputKind, Verdict};

use crate::config::Modifier;

/// The keysyms of the keys the filter takes while the switcher is open.
const ESCAPE: u32 = 0xff1b;
const RETURN: u32 = 0xff0d;
const KEYPAD_ENTER: u32 = 0xff8d;
const LEFT: u32 = 0xff51;
const RIGHT: u32 = 0xff53;

/// Every modifier, in the order a key's keysym is looked up.
const MODIFIERS: [Modifier; 4] = [Modifier::Alt, Modifier::Shift, Modifier::Ctrl, Modifier::Super];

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

/// The modifier a key of `keysym` holds, or `None` for another key.
fn modifier_of(keysym: u32) -> Option<Modifier> {
    MODIFIERS
        .into_iter()
        .find(|modifier| modifier.keysyms().contains(&keysym))
}

/// The record the filter and the plugin thread share.
pub(crate) struct Keys {
    /// Whether the switcher is open: the filter takes its keys and reports the modifiers' release only then.
    open: AtomicBool,
    /// The modifier keys held now, by their code, each with the modifier its keysym named when it went down. A release is matched
    /// by its code, so a key whose keymap changed while it was down still lets go of its modifier.
    held: Mutex<Vec<(u32, Modifier)>>,
    /// The modifiers of the chord: the chord is held while each has a key down.
    chord: Vec<Modifier>,
}

impl Keys {
    /// The record for a chord holding `modifiers`.
    pub(crate) fn new(modifiers: &[Modifier]) -> Arc<Keys> {
        let chord = modifiers
            .iter()
            .copied()
            .filter(|modifier| modifiers.len() == 1 || *modifier != Modifier::Shift)
            .collect();
        Arc::new(Keys {
            open: AtomicBool::new(false),
            held: Mutex::new(Vec::new()),
            chord,
        })
    }

    fn held(&self) -> MutexGuard<'_, Vec<(u32, Modifier)>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether every modifier of the chord has a key down in `held`. A chord with no modifier is never let go: Return or Escape
    /// ends its switch.
    fn chord_held(&self, held: &[(u32, Modifier)]) -> bool {
        self.chord
            .iter()
            .all(|modifier| held.iter().any(|(_, down)| down == modifier))
    }

    /// Whether the chord with no modifier: its switch never ends by a release.
    pub(crate) fn has_modifiers(&self) -> bool {
        !self.chord.is_empty()
    }

    /// Marks the switcher open, and answers whether the chord is still held. When it is not, the user let go before the panel was
    /// there: the caller switches at once. The filter, which lets go of the key under the lock and then reads `open`, and this,
    /// which sets `open` and then reads the keys under the lock, cannot both miss the release: whichever takes the lock second sees
    /// what the other did before it.
    pub(crate) fn open(&self) -> bool {
        self.open.store(true, Ordering::SeqCst);
        self.still_held()
    }

    /// Whether the chord's modifiers are held now.
    pub(crate) fn still_held(&self) -> bool {
        !self.has_modifiers() || self.chord_held(&self.held())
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
        // Whether the event is a modifier's, and for a release of a held modifier key whether the chord is held after it.
        let (modifier, chord_held) = {
            let mut held = self.held();
            if pressed {
                let modifier = modifier_of(event.keysym);
                if let Some(modifier) = modifier
                    && !held.iter().any(|(code, _)| *code == event.code)
                {
                    held.push((event.code, modifier));
                }
                (modifier.is_some(), None)
            } else {
                let before = held.len();
                held.retain(|(code, _)| *code != event.code);
                let released = held.len() != before;
                (released, released.then(|| self.chord_held(&held)))
            }
        };
        if modifier {
            if chord_held == Some(false) && self.has_modifiers() && self.open.swap(false, Ordering::SeqCst) {
                return (Verdict::Pass, Some(Action::Commit));
            }
            return (Verdict::Pass, None);
        }
        if !self.open.load(Ordering::SeqCst) {
            return (Verdict::Pass, None);
        }
        let action = match event.keysym {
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

    /// Keysyms of the keys the tests press.
    const ALT_L: u32 = 0xffe9;
    const ALT_R: u32 = 0xffea;
    const SHIFT_L: u32 = 0xffe1;
    const SUPER_L: u32 = 0xffeb;
    const TAB: u32 = 0xff09;
    const A: u32 = 0x61;

    /// The key `code` of `keysym`, pressed or released.
    fn key(code: u32, keysym: u32, pressed: bool) -> InputEvent<'static> {
        let mut event = InputEvent::key(code, pressed);
        event.keysym = keysym;
        event
    }

    #[test]
    fn letting_go_of_alt_while_open_switches_once() {
        let keys = Keys::new(&[Modifier::Alt]);
        assert_eq!(keys.filter(&key(56, ALT_L, true)), (Verdict::Pass, None));
        assert!(keys.open(), "Alt is held as the switcher opens");
        assert_eq!(
            keys.filter(&key(15, TAB, true)),
            (Verdict::Pass, None),
            "Tab is the claim's, not the filter's"
        );
        assert_eq!(
            keys.filter(&key(56, ALT_L, false)),
            (Verdict::Pass, Some(Action::Commit))
        );
        assert_eq!(
            keys.filter(&key(56, ALT_L, false)),
            (Verdict::Pass, None),
            "the switch ends once"
        );
    }

    #[test]
    fn alt_let_go_before_the_switcher_opens_switches_at_once() {
        let keys = Keys::new(&[Modifier::Alt]);
        keys.filter(&key(100, ALT_R, true));
        keys.filter(&key(100, ALT_R, false));
        assert!(!keys.open(), "the caller switches at once");
    }

    #[test]
    fn either_alt_key_holds_the_chord_and_shift_does_not_end_it() {
        let keys = Keys::new(&[Modifier::Alt, Modifier::Shift]);
        keys.filter(&key(56, ALT_L, true));
        keys.filter(&key(42, SHIFT_L, true));
        assert!(keys.open());
        keys.filter(&key(100, ALT_R, true));
        assert_eq!(
            keys.filter(&key(42, SHIFT_L, false)).1,
            None,
            "letting go of Shift goes on"
        );
        assert_eq!(
            keys.filter(&key(56, ALT_L, false)).1,
            None,
            "the right Alt is still down"
        );
        assert_eq!(keys.filter(&key(100, ALT_R, false)).1, Some(Action::Commit));
    }

    #[test]
    fn alt_is_the_key_the_keymap_makes_alt_whatever_its_code() {
        // `altwin:swap_alt_win`: the left Super key (125) is Alt_L and the left Alt key (56) Super_L.
        let keys = Keys::new(&[Modifier::Alt]);
        keys.filter(&key(125, ALT_L, true));
        assert!(keys.open(), "the key the keymap makes Alt holds the chord");
        assert_eq!(keys.filter(&key(56, SUPER_L, true)).1, None);
        assert_eq!(
            keys.filter(&key(56, SUPER_L, false)).1,
            None,
            "letting go of the key on Alt's code is not letting go of Alt"
        );
        assert_eq!(keys.filter(&key(125, ALT_L, false)).1, Some(Action::Commit));
    }

    #[test]
    fn a_key_is_let_go_by_its_code_even_when_the_keymap_changed_under_it() {
        let keys = Keys::new(&[Modifier::Alt]);
        keys.filter(&key(56, ALT_L, true));
        assert!(keys.open());
        assert_eq!(
            keys.filter(&key(56, A, false)).1,
            Some(Action::Commit),
            "the release of the key that went down as Alt lets go of Alt"
        );
    }

    #[test]
    fn the_switchers_own_keys_are_taken_only_while_open() {
        let keys = Keys::new(&[Modifier::Alt]);
        assert_eq!(keys.filter(&key(1, ESCAPE, true)), (Verdict::Pass, None));
        keys.filter(&key(56, ALT_L, true));
        keys.open();
        assert_eq!(
            keys.filter(&key(1, ESCAPE, true)),
            (Verdict::Drop, Some(Action::Cancel))
        );
        assert_eq!(keys.filter(&key(1, ESCAPE, false)), (Verdict::Drop, None));
        assert_eq!(
            keys.filter(&key(105, LEFT, true)),
            (Verdict::Drop, Some(Action::Step(-1)))
        );
        assert_eq!(
            keys.filter(&key(28, RETURN, true)),
            (Verdict::Drop, Some(Action::Commit))
        );
        assert_eq!(
            keys.filter(&key(30, A, true)),
            (Verdict::Pass, None),
            "another key reaches the client"
        );
    }

    #[test]
    fn a_chord_with_no_modifier_never_ends_by_a_release() {
        let keys = Keys::new(&[]);
        assert!(keys.open());
        assert_eq!(keys.filter(&key(56, ALT_L, false)).1, None);
        assert_eq!(keys.filter(&key(28, RETURN, true)).1, Some(Action::Commit));
    }

    #[test]
    fn a_step_wraps_at_both_ends() {
        assert_eq!(step(0, 3, -1), 2);
        assert_eq!(step(2, 3, 1), 0);
        assert_eq!(step(1, 3, 1), 2);
        assert_eq!(step(0, 0, 1), 0);
    }
}
