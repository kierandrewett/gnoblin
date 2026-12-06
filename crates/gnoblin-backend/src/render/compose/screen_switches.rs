//! The switches a plugin writes on a screen node: `powered`, the panel's power, and `black_out`, black in place of the
//! desktop.
//!
//! A move out of `compose.rs` like `seat_input.rs`: these are methods of [`Composer`] and read its fields. What the switches
//! do is `gnoblin-wayland`'s (`screen_switches.rs` there switches the power and draws the black); what lives here is the
//! tree's part: reading the values the plugin wrote, and clearing them when the plugin host lets go of the tree.

use super::*;

/// What the plugin asked of one output: its screen node's `powered` and `black_out`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenSwitches {
    /// Whether the panel is to be lit.
    pub powered: bool,
    /// Whether the output is to show black.
    pub black_out: bool,
}

impl Default for ScreenSwitches {
    /// What an output nobody wrote on asks for: lit, and showing the desktop.
    fn default() -> Self {
        Self {
            powered: true,
            black_out: false,
        }
    }
}

/// The switches with the value each has when the plugin has no say. `frame_events` goes back with them: no frame is
/// reported once the plugin that asked is gone.
const SWITCH_KEYS: [(&str, bool); 3] = [
    (member::screen::POWERED, true),
    (member::screen::BLACK_OUT, false),
    (member::screen::FRAME_EVENTS, false),
];

impl Composer {
    /// What the plugin asked of `output`. A value nobody wrote, and an output with no screen node, read as
    /// [`ScreenSwitches::default`].
    #[must_use]
    pub fn screen_switches(&self, output: OutputId) -> ScreenSwitches {
        let Some(node) = self.screens.get(&output).copied() else {
            return ScreenSwitches::default();
        };
        let flag = |key: &str, unset: bool| match self.scene.value(node, key) {
            Some(TreeValue::Bool(value)) => *value,
            _ => unset,
        };
        ScreenSwitches {
            powered: flag(member::screen::POWERED, true),
            black_out: flag(member::screen::BLACK_OUT, false),
        }
    }

    /// Gives every output back to the compositor: writes each screen's `powered` and `black_out` the plugin wrote back
    /// to their defaults. Published like any other change, so the next plugin starts from screens nobody switched, and a
    /// session is never left dark by a plugin that is gone.
    pub fn release_screen_switches(&mut self) {
        let nodes: Vec<NodeId> = self.screens.values().copied().collect();
        for node in nodes {
            for (key, unset) in SWITCH_KEYS {
                // Only what the plugin wrote goes back: a value nobody wrote reads as its default already.
                if self.scene.value(node, key).is_some() {
                    self.write(node, key, TreeValue::Bool(unset));
                }
            }
        }
    }
}
