//! A tap of Super: Super pressed and let go on its own, with no other key or button between, within a short time. An input filter
//! on the compositor thread reads it, in order with every other key, and passes every event on: Super still reaches the client, and
//! Super with another key is that key's chord as before.
//!
//! Super is the key the keymap makes Super (its keysym), whatever its code: a layout that moves Super to another key
//! (`altwin:swap_alt_win`, `caps:super`) and a virtual keyboard with its own keymap tap it with the key they name.
//!
//! A key the compositor marks [`key_flags::SHORTCUTS_INHIBITED`] goes to a window that has taken the session's shortcuts (a remote
//! desktop, a virtual machine's viewer, a nested session): Super there is that window's, so it is no tap.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use gnoblin::hooks::{InputEvent, InputKind, key_flags};

/// The keysyms of the two Super keys, `Super_L` and `Super_R`.
const SUPER: [u32; 2] = [0xffeb, 0xffec];

/// The longest a tap holds Super, in microseconds: longer is a held key, not a tap.
const LONGEST_US: u64 = 600_000;

/// What the filter keeps between events.
#[derive(Default)]
pub(crate) struct Tap {
    /// The code of the Super key that is down and could still be a tap, plus one; zero for none. Its release is matched by the
    /// code, so a keymap that changed while the key was down does not leave the tap armed.
    armed: AtomicU32,
    /// When it went down.
    since_us: AtomicU64,
}

impl Tap {
    /// Reads one event; answers whether it ends a tap.
    pub(crate) fn tapped(&self, event: &InputEvent<'_>) -> bool {
        if event.kind == InputKind::Key && event.flags & key_flags::SHORTCUTS_INHIBITED != 0 {
            self.armed.store(0, Ordering::SeqCst);
            return false;
        }
        let pressed = event.pressed();
        match event.kind {
            InputKind::Key if pressed && SUPER.contains(&event.keysym) => {
                self.since_us.store(event.time_us, Ordering::SeqCst);
                self.armed.store(event.code.saturating_add(1), Ordering::SeqCst);
                false
            }
            InputKind::Key if !pressed => {
                let armed = self.armed.load(Ordering::SeqCst);
                if armed == 0 || armed != event.code.saturating_add(1) {
                    return false;
                }
                self.armed.store(0, Ordering::SeqCst);
                event.time_us.saturating_sub(self.since_us.load(Ordering::SeqCst)) <= LONGEST_US
            }
            InputKind::Key | InputKind::PointerButton | InputKind::PointerAxis | InputKind::PointerScroll
                if pressed || event.kind == InputKind::PointerAxis || event.kind == InputKind::PointerScroll =>
            {
                self.armed.store(0, Ordering::SeqCst);
                false
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUPER_L: u32 = 0xffeb;
    const SUPER_R: u32 = 0xffec;
    const ALT_L: u32 = 0xffe9;
    const ONE: u32 = 0x31;

    fn key(code: u32, keysym: u32, pressed: bool, at_ms: u64) -> InputEvent<'static> {
        let mut event = InputEvent::key(code, pressed);
        event.keysym = keysym;
        event.time_us = at_ms * 1000;
        event
    }

    #[test]
    fn super_pressed_and_let_go_alone_is_a_tap() {
        let tap = Tap::default();
        assert!(!tap.tapped(&key(125, SUPER_L, true, 0)));
        assert!(tap.tapped(&key(125, SUPER_L, false, 120)));
        assert!(!tap.tapped(&key(125, SUPER_L, false, 130)), "one release is one tap");
    }

    #[test]
    fn super_with_another_key_is_that_chord_and_no_tap() {
        let tap = Tap::default();
        tap.tapped(&key(126, SUPER_R, true, 0));
        tap.tapped(&key(2, ONE, true, 50));
        tap.tapped(&key(2, ONE, false, 80));
        assert!(!tap.tapped(&key(126, SUPER_R, false, 100)));
    }

    #[test]
    fn super_with_a_button_is_a_drag_and_no_tap() {
        let tap = Tap::default();
        tap.tapped(&key(125, SUPER_L, true, 0));
        tap.tapped(&InputEvent::button(0x110, true));
        assert!(!tap.tapped(&key(125, SUPER_L, false, 100)));
    }

    #[test]
    fn super_held_long_is_no_tap() {
        let tap = Tap::default();
        tap.tapped(&key(125, SUPER_L, true, 0));
        assert!(!tap.tapped(&key(125, SUPER_L, false, 900)));
    }

    #[test]
    fn super_is_the_key_the_keymap_makes_super_whatever_its_code() {
        // `altwin:swap_alt_win`: the left Alt key (56) is Super_L and the left Super key (125) Alt_L.
        let tap = Tap::default();
        tap.tapped(&key(125, ALT_L, true, 0));
        assert!(
            !tap.tapped(&key(125, ALT_L, false, 100)),
            "the key on Super's code is Alt"
        );
        tap.tapped(&key(56, SUPER_L, true, 200));
        assert!(
            tap.tapped(&key(56, SUPER_L, false, 300)),
            "the key the keymap makes Super taps"
        );
    }

    #[test]
    fn super_in_a_window_that_inhibits_shortcuts_is_no_tap() {
        let grabbed = |mut event: InputEvent<'static>| {
            event.flags = key_flags::SHORTCUTS_INHIBITED;
            event
        };
        let tap = Tap::default();
        tap.tapped(&grabbed(key(125, SUPER_L, true, 0)));
        assert!(
            !tap.tapped(&grabbed(key(125, SUPER_L, false, 100))),
            "the grabbing window has Super"
        );
        tap.tapped(&key(125, SUPER_L, true, 200));
        assert!(
            !tap.tapped(&grabbed(key(125, SUPER_L, false, 300))),
            "let go in a grabbing window, it is that window's"
        );
        tap.tapped(&key(125, SUPER_L, true, 400));
        assert!(
            tap.tapped(&key(125, SUPER_L, false, 500)),
            "in a window that inhibits nothing it taps again"
        );
    }

    #[test]
    fn a_tap_is_let_go_by_its_code() {
        let tap = Tap::default();
        tap.tapped(&key(125, SUPER_L, true, 0));
        assert!(
            !tap.tapped(&key(2, ONE, false, 50)),
            "another key's release ends nothing"
        );
        assert!(
            tap.tapped(&key(125, ONE, false, 100)),
            "the key that went down as Super ends the tap"
        );
    }
}
