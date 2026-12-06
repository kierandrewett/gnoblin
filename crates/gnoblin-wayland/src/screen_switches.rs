//! The switches a plugin writes on a screen node: `powered`, the panel's power (DPMS), and `black_out`, black in place of
//! the desktop.
//!
//! Each frame, after the plugin's transactions have applied, the compositor reads them (`Composer::screen_switches`) and
//! acts on a change. A change of `powered` is queued as a power request on the same queue a
//! `zwlr_output_power_manager_v1` client's request goes to (`output_control.rs`), so the backend sees one switch and the
//! power object's holder hears the new mode; the output keeps its place, its mode and its windows. `black_out` makes
//! [`State::frame`](crate::State) describe black for the output once, and nothing after, until it is cleared, when the
//! output is damaged whole and the desktop is drawn again.
//!
//! # Failure modes
//!
//! 1. **The plugin goes with an output dark.** Nobody is left to light it, so the composer clears the plugin's values the
//!    frame the plugin host is seen detached, and the outputs it switched off are lit again:
//!    `a_plugin_that_lets_go_lights_the_outputs_it_switched_off`.
//! 2. **The session locks while an output is black.** The lock screen must show, so a locked session draws no black; the
//!    black is back after the unlock if the plugin still asks for it.
//! 3. **A backend that cannot switch power.** The request is refused there and logged (`apply_output_controls`); the
//!    panel stays lit and the value stays what the plugin wrote.
//! 4. **A client of the power protocol switches the same output.** The latest request wins: only a change of `powered`
//!    is queued, so the plugin does not fight a client that lit an output it left off.

use std::collections::{BTreeMap, BTreeSet};

use gnoblin_lock::State as LockState;
use gnoblin_render_frame::frame::OutputFrame;
use gnoblin_types::{OutputId, Rect};

use crate::State;

/// What the compositor did with the plugin's switches so far.
#[derive(Debug, Default)]
pub(crate) struct ScreenSwitchState {
    /// The outputs the plugin switched off and has not lit again.
    dark: BTreeSet<OutputId>,
    /// The outputs drawn black, each with whether its black frame has been described.
    black: BTreeMap<OutputId, bool>,
}

impl State {
    /// Reads the plugin's switches and acts on what changed. A plugin host that no longer holds the tree has its values
    /// cleared first, which lights the outputs it switched off and draws the desktop on the ones it blacked out.
    pub(crate) fn follow_screen_switches(&mut self) {
        if !self.composer.holder_attached() {
            self.composer.release_screen_switches();
        }
        let unlocked = self.lock.state() == LockState::Unlocked;
        let outputs: Vec<OutputId> = self.outputs.iter().map(|entry| entry.backend).collect();
        for &output in &outputs {
            let asked = self.composer.screen_switches(output);
            let dark = self.screen_switches.dark.contains(&output);
            if asked.powered == dark {
                if asked.powered {
                    self.screen_switches.dark.remove(&output);
                } else {
                    self.screen_switches.dark.insert(output);
                }
                self.output_controls.queue_power(output, asked.powered);
            }
            let black = asked.black_out && unlocked;
            if black != self.screen_switches.black.contains_key(&output) {
                if black {
                    self.screen_switches.black.insert(output, false);
                } else {
                    self.screen_switches.black.remove(&output);
                }
                self.composer.damage_output(output);
            }
        }
        // An output that went away takes what was asked of it.
        self.screen_switches.dark.retain(|output| outputs.contains(output));
        self.screen_switches.black.retain(|output, _| outputs.contains(output));
    }

    /// Describes the frame of a blacked-out output: black, with no pointer. `None` when the output is not blacked out;
    /// otherwise whether there is something to draw, which is only the first frame after the switch.
    pub(crate) fn black_out_frame(&mut self, output: OutputId, frame: &mut OutputFrame) -> Option<bool> {
        let described = self.screen_switches.black.get_mut(&output)?;
        frame.clear();
        frame.set_cursor_image(None);
        if *described {
            return Some(false);
        }
        *described = true;
        let rect = self.output_rect(output).unwrap_or_default();
        frame.push_damage(Rect::new(0, 0, rect.width, rect.height));
        self.last_frame = Some((output, frame.damage().to_vec()));
        Some(true)
    }
}
