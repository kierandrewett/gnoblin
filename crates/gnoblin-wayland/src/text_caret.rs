//! The text field of the window with the keyboard: the seat's `text_input` and `caret` properties, and `Seat.commit_text`.
//!
//! A client that wants input-method help enables a `zwp_text_input_v3` while its window has the keyboard, and tells it where
//! its caret is with `set_cursor_rectangle`, in its own surface's coordinates. The compositor keeps that record
//! (`gnoblin_wayland_protocols::zwp_text_input_v3`), whether or not an input method is bound, and this module is what a
//! plugin sees of it:
//!
//! - `text_input` is true while the focused window has an enabled text input; `caret` is the rectangle x, y, width, height
//!   when that text input also said where its caret is, in the layout's logical pixels (the space a window node's `x` and
//!   `y` and a screen node's `x` and `y` are in), and empty when it did not. They are published once a turn, so a plugin
//!   hears one change however many requests the client made, and the caret follows its window when the window moves.
//! - `commit_text` types a string into the enabled text input, as an input method's `commit_string` does, and answers the
//!   call: `ok`, or an error of `no-text-input` (no text input of the focused window is enabled), `locked` (the session is
//!   locked) or `refused`.
//!
//! # Failure modes
//!
//! 1. **A caret in the wrong place.** A caret is in the coordinates of the surface the text input entered, which is the
//!    surface the keyboard focuses: a window's own surface, or a popup that grabbed the keyboard. The layout position of a
//!    window's surface is the window's frame less the offset of its window geometry; a popup's is that plus the popup's own
//!    place (`popup_origin`, the one the pointer finds it from), so a field in a GTK popover or a browser's address-bar popup
//!    has its caret mapped like a window's. A text field drawn in a subsurface reports its caret in the coordinates of the
//!    surface that holds the keyboard, because a subsurface never holds it. A layer surface is placed by its output, not by a
//!    window frame: a text field of a layer surface or of its popups has `text_input` true and `caret` empty.
//! 2. **A caret that outlives its field.** `enable` resets the caret and a keyboard focus change resets every text input, so
//!    the property goes back to false when the field is disabled or the window loses the keyboard.
//! 3. **Typing into a locked session.** A plugin's text is refused while the session is locked, as its keys are.

use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::TreeCall;
use gnoblin_wayland_protocols::zwp_text_input_v3 as text_input;
use smithay::desktop::{PopupKind, find_popup_root_surface};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::text_input::TextInputSeat;

use crate::log;
use crate::popup::{geometry_origin, popup_origin};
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
    /// the surface belongs to a window: its own surface, or a popup of it.
    fn caret_in_layout(&self, caret: text_input::Caret) -> Option<[f64; 4]> {
        let surface = self.seat.text_input().focus()?;
        let origin = self.window_surface_origin(&surface)?;
        Some([
            f64::from(origin.x + caret.x),
            f64::from(origin.y + caret.y),
            f64::from(caret.width),
            f64::from(caret.height),
        ])
    }

    /// Where the origin of a window's surface, or of a popup that hangs from one, is in the layout. A window's frame is its
    /// window geometry, which starts at an offset inside its surface, and a popup is placed from the toplevel's geometry.
    fn window_surface_origin(&self, surface: &WlSurface) -> Option<Point<i32, Logical>> {
        let (root, offset) = match self.popups.find_popup(surface) {
            Some(popup) => {
                let PopupKind::Xdg(xdg) = &popup else {
                    return None;
                };
                let root = find_popup_root_surface(&popup).ok()?;
                let offset = popup_origin(&root, &popup, xdg);
                (root, offset)
            }
            None => (surface.clone(), Point::default()),
        };
        let window = self.window_of(&root)?;
        let frame = self.composer.window_frame(window)?;
        let geometry = geometry_origin(&root);
        Some(Point::from((
            frame.x - geometry.x + offset.x,
            frame.y - geometry.y + offset.y,
        )))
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
