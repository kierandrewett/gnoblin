//! A tap of Super: Super pressed and let go on its own, with no other key or button between, within a short time. An input filter
//! on the compositor thread reads it, in order with every other key, and passes every event on: Super still reaches the client, and
//! Super with another key is that key's chord as before.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gnoblin::hooks::{InputEvent, InputKind};

/// The evdev codes of the two Super keys.
const SUPER: [u32; 2] = [125, 126];

/// The longest a tap holds Super, in microseconds: longer is a held key, not a tap.
const LONGEST_US: u64 = 600_000;

/// What the filter keeps between events.
#[derive(Default)]
pub(crate) struct Tap {
    /// Whether the Super that is down could still be a tap.
    armed: AtomicBool,
    /// When it went down.
    since_us: AtomicU64,
}

impl Tap {
    /// Reads one event; answers whether it ends a tap.
    pub(crate) fn tapped(&self, event: &InputEvent<'_>) -> bool {
        match event.kind {
            InputKind::Key if SUPER.contains(&event.code) => {
                if event.pressed() {
                    self.since_us.store(event.time_us, Ordering::SeqCst);
                    self.armed.store(true, Ordering::SeqCst);
                    false
                } else {
                    let held = event.time_us.saturating_sub(self.since_us.load(Ordering::SeqCst));
                    self.armed.swap(false, Ordering::SeqCst) && held <= LONGEST_US
                }
            }
            InputKind::Key | InputKind::PointerButton | InputKind::PointerAxis | InputKind::PointerScroll
                if event.pressed()
                    || event.kind == InputKind::PointerAxis
                    || event.kind == InputKind::PointerScroll =>
            {
                self.armed.store(false, Ordering::SeqCst);
                false
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: u32, pressed: bool, at_ms: u64) -> InputEvent<'static> {
        let mut event = InputEvent::key(code, pressed);
        event.time_us = at_ms * 1000;
        event
    }

    #[test]
    fn super_pressed_and_let_go_alone_is_a_tap() {
        let tap = Tap::default();
        assert!(!tap.tapped(&key(125, true, 0)));
        assert!(tap.tapped(&key(125, false, 120)));
        assert!(!tap.tapped(&key(125, false, 130)), "one release is one tap");
    }

    #[test]
    fn super_with_another_key_is_that_chord_and_no_tap() {
        let tap = Tap::default();
        tap.tapped(&key(126, true, 0));
        tap.tapped(&key(2, true, 50));
        tap.tapped(&key(2, false, 80));
        assert!(!tap.tapped(&key(126, false, 100)));
    }

    #[test]
    fn super_with_a_button_is_a_drag_and_no_tap() {
        let tap = Tap::default();
        tap.tapped(&key(125, true, 0));
        tap.tapped(&InputEvent::button(0x110, true));
        assert!(!tap.tapped(&key(125, false, 100)));
    }

    #[test]
    fn super_held_long_is_no_tap() {
        let tap = Tap::default();
        tap.tapped(&key(125, true, 0));
        assert!(!tap.tapped(&key(125, false, 900)));
    }
}
