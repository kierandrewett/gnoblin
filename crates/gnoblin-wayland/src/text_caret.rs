//! The text field of the window with the keyboard: the seat's `text_input` and `caret` properties, and `Seat.commit_text`.
//!
//! A client that wants input-method help enables a `zwp_text_input_v3` while its window has the keyboard, and tells it where
//! its caret is with `set_cursor_rectangle`, in its own surface's coordinates. The compositor keeps that record
//! (`gnoblin_wayland_protocols::zwp_text_input_v3`), whether or not an input method is bound, and this module is what a
//! plugin sees of it:
//!
//! - `text_input` is true while the focused window has an enabled text input; `caret` is true when that text input also said
//!   where its caret is, and `caret_x`, `caret_y`, `caret_width` and `caret_height` are that rectangle in the layout's
//!   logical pixels (the space a window node's `x` and `y` and a screen node's `x` and `y` are in). They are published once a
//!   turn, so a plugin hears one change however many requests the client made, and the caret follows its window when the
//!   window moves.
//! - `commit_text` types a string into the enabled text input, as an input method's `commit_string` does, and answers the
//!   call: `ok`, or an error of `no-text-input` (no text input of the focused window is enabled), `locked` (the session is
//!   locked) or `refused`.
//!
//! # Failure modes
//!
//! 1. **A caret in the wrong place.** A caret is the surface's own coordinates; the layout position of that surface is the
//!    window's frame less the offset of its window geometry, which is where a popup's position is measured from too
//!    (`popup_origin`). A text field in a popup or a subsurface has no window of its own, so `text_input` is true and `caret`
//!    false.
//! 2. **A caret that outlives its field.** `enable` resets the caret and a keyboard focus change resets every text input, so
//!    the property goes back to false when the field is disabled or the window loses the keyboard.
//! 3. **Typing into a locked session.** A plugin's text is refused while the session is locked, as its keys are.

use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::TreeCall;
use gnoblin_wayland_protocols::zwp_text_input_v3 as text_input;
use smithay::wayland::text_input::TextInputSeat;

use crate::log;
use crate::popup::geometry_origin;
use crate::state::State;

impl State {
    /// Publishes whether the window with the keyboard has an enabled text input and where its caret is, on the main seat.
    /// Only a change is published, so it is cheap to call once a turn.
    pub(crate) fn publish_text_input(&mut self) {
        let field = text_input::enabled_field(self);
        let caret = field
            .and_then(|field| field.caret)
            .and_then(|caret| self.caret_in_layout(caret));
        self.composer.publish_main_seat_text_input(field.is_some(), caret);
    }

    /// A caret given in the focused surface's coordinates, as `[x, y, width, height]` in the layout's logical pixels, when
    /// the surface is a window's own.
    fn caret_in_layout(&self, caret: text_input::Caret) -> Option<[f64; 4]> {
        let surface = self.seat.text_input().focus()?;
        let window = self.window_of(&surface)?;
        let frame = self.composer.window_frame(window)?;
        let origin = geometry_origin(&surface);
        Some([
            f64::from(frame.x - origin.x + caret.x),
            f64::from(frame.y - origin.y + caret.y),
            f64::from(caret.width),
            f64::from(caret.height),
        ])
    }

    /// Applies one seat `commit_text` call: types the text into the focused window's enabled text input, and answers the
    /// call. It is refused unless it comes from the plugin host on the main seat while the session is unlocked.
    pub(crate) fn commit_seat_text(&mut self, call: &TreeCall) {
        let outcome = if self.composer.main_seat_node() != Some(call.node) || !self.composer.holder_attached() {
            Err("refused")
        } else if self.lock.state() != LockState::Unlocked {
            Err("locked")
        } else if call.text.expose().is_empty() {
            Err("refused")
        } else {
            text_input::commit_string(self, call.text.expose()).map_err(|text_input::NoEnabledField| "no-text-input")
        };
        match outcome {
            Ok(()) => log::debug!(area = "text-input", "a plugin typed into the focused text input"),
            Err(error) => log::debug!(area = "text-input", error, "a plugin's text was refused"),
        }
        if call.token != 0 {
            match outcome {
                Ok(()) => self.tree.answer(call.token, "ok".to_owned(), String::new()),
                Err(error) => self.tree.answer(call.token, String::new(), error.to_owned()),
            }
        }
    }
}
