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

    /// The colour transform the plugin wrote on `output`'s screen node (`colour_matrix`), as four rows of five, or `None`
    /// for none: nothing written, the empty list, or a value that is not 20 finite numbers (the tree refuses those).
    #[must_use]
    pub fn screen_colour_matrix(&self, output: OutputId) -> Option<[[f32; 5]; 4]> {
        let node = self.screens.get(&output).copied()?;
        let Some(TreeValue::ListDouble(numbers)) = self.scene.value(node, member::screen::COLOUR_MATRIX) else {
            return None;
        };
        if numbers.len() != 20 || !numbers.iter().all(|number| number.is_finite()) {
            return None;
        }
        let mut rows = [[0.0_f32; 5]; 4];
        for (index, number) in numbers.iter().enumerate() {
            rows[index / 5][index % 5] = *number as f32;
        }
        Some(rows)
    }

    /// The rectangle the plugin wrote on `output`'s screen node as the one windows are placed in (`area`), or `None` for the
    /// whole output: nothing written, the empty list, or a value that is not a rectangle (the tree refuses those).
    #[must_use]
    pub fn screen_area(&self, output: OutputId) -> Option<Rect> {
        let node = self.screens.get(&output).copied()?;
        let Some(TreeValue::ListDouble(numbers)) = self.scene.value(node, member::screen::AREA) else {
            return None;
        };
        let [x, y, width, height] = numbers.as_slice() else {
            return None;
        };
        if !(x.is_finite()
            && y.is_finite()
            && *width >= 1.0
            && *height >= 1.0
            && width.is_finite()
            && height.is_finite())
        {
            return None;
        }
        // Saturating casts: a value past the integer range is as large as a rectangle can be.
        Some(Rect::new(
            x.round() as i32,
            y.round() as i32,
            width.round() as u32,
            height.round() as u32,
        ))
    }

    /// The strips the plugins' own bars took from `output`'s edges, as the std library wrote them on its screen node
    /// (`reserve`), in whole pixels. Nothing written, the empty list and an output with no screen node reserve nothing.
    #[must_use]
    pub fn screen_reserve(&self, output: OutputId) -> Insets {
        let Some(node) = self.screens.get(&output).copied() else {
            return Insets::ZERO;
        };
        let Some(TreeValue::ListDouble(numbers)) = self.scene.value(node, member::screen::RESERVE) else {
            return Insets::ZERO;
        };
        // Saturating casts: a value past the integer range reserves as much as an inset can.
        match numbers.as_slice() {
            [top, right, bottom, left] => Insets::new(
                top.round() as i32,
                right.round() as i32,
                bottom.round() as i32,
                left.round() as i32,
            ),
            _ => Insets::ZERO,
        }
    }

    /// Gives every output back to the compositor: writes each screen's `powered`, `black_out`, `colour_matrix`, `area` and
    /// `reserve` the plugin wrote back to their defaults. Published like any other change, so the next plugin starts from
    /// screens nobody switched, and a session is never left dark, or tinted, or with its windows kept out of a corner, by a
    /// plugin that is gone.
    pub fn release_screen_switches(&mut self) {
        let nodes: Vec<NodeId> = self.screens.values().copied().collect();
        for node in nodes {
            for (key, unset) in SWITCH_KEYS {
                // Only what the plugin wrote goes back: a value nobody wrote reads as its default already.
                if self.scene.value(node, key).is_some() {
                    self.write(node, key, TreeValue::Bool(unset));
                }
            }
            for (key, unset) in [
                (member::screen::COLOUR_MATRIX, Vec::new()),
                (member::screen::AREA, Vec::new()),
                (member::screen::RESERVE, Vec::new()),
            ] {
                if matches!(self.scene.value(node, key), Some(TreeValue::ListDouble(numbers)) if *numbers != unset) {
                    self.write(node, key, TreeValue::ListDouble(unset));
                }
            }
        }
    }
}
