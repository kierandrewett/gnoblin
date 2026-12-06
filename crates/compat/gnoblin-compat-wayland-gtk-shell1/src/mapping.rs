//! The protocol's values, mapped onto the compositor's.
//!
//! Everything here is a pure function of the protocol's own numbers, so the mapping is
//! testable without a socket, a seat or a session. The dispatch in [`crate::global`]
//! performs what this module answers; nothing here touches a surface.
//!
//! The one rule the module exists for: a gesture is **not** an action. GTK sends
//! `double_click`, `middle_click` or `right_click`, and which of those maximises,
//! lowers or opens a menu is the plugin's decision (std's `window_state.titlebar_*`,
//! which the bundled `window-state` plugin sets from its block of `config.kdl`). A
//! mapping that baked the actions in would make that setting a lie for exactly the
//! applications that draw their own titlebars.

use gnoblin_wayland::TitlebarGesture;

/// The three titlebar gestures the protocol defines.
///
/// The numbers are the protocol's own `gesture` enum, which is not ordered by
/// convention: 1 is a double click, 2 a right click and 3 a middle click.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gesture {
    /// Two clicks in quick succession on the titlebar.
    DoubleClick,
    /// A right click on the titlebar.
    RightClick,
    /// A middle click on the titlebar.
    MiddleClick,
}

/// A gesture number the protocol does not define.
///
/// The protocol's answer is the `invalid_gesture` error on that client, so this is a
/// value rather than a default: a caller that treated it as a double click would
/// maximise a window because a client sent a number it invented.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UnknownGesture {
    /// The number the client sent.
    pub raw: u32,
}

impl Gesture {
    /// The gesture a protocol number names.
    ///
    /// # Errors
    ///
    /// [`UnknownGesture`] for anything other than 1, 2 or 3.
    pub fn parse(raw: u32) -> Result<Self, UnknownGesture> {
        match raw {
            1 => Ok(Self::DoubleClick),
            2 => Ok(Self::RightClick),
            3 => Ok(Self::MiddleClick),
            raw => Err(UnknownGesture { raw }),
        }
    }

    /// The compositor's name for the gesture, which the session hands to the plugin.
    #[must_use]
    pub fn titlebar(self) -> TitlebarGesture {
        match self {
            Self::DoubleClick => TitlebarGesture::DoubleClick,
            Self::RightClick => TitlebarGesture::RightClick,
            Self::MiddleClick => TitlebarGesture::MiddleClick,
        }
    }
}

/// The gesture a client sent, in the compositor's words.
///
/// # Errors
///
/// [`UnknownGesture`] for a number the protocol does not define.
pub fn resolve(raw: u32) -> Result<TitlebarGesture, UnknownGesture> {
    Gesture::parse(raw).map(Gesture::titlebar)
}

/// One `gtk_surface1` request, in the vocabulary the host traits use.
///
/// The dispatch turns a protocol request into one of these and hands it to the host,
/// so the mapping from wire values to desktop meanings is a plain value a test can
/// compare, and the code that performs it is one `match` in [`crate::global`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Requested {
    /// `set_dbus_properties`: the application id the client declared.
    AppId(String),
    /// `set_modal` or `unset_modal`.
    Modal(bool),
    /// `present`, with the client's own timestamp.
    Present(u32),
    /// `request_focus`, with the startup id the client named.
    Focus(Option<String>),
    /// `titlebar_gesture`, as the gesture the plugin is handed.
    Titlebar(TitlebarGesture),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each protocol number reaches the gesture it names, so the plugin hears the click the user made; what that click
    /// does is the plugin's setting, not this mapping's.
    #[test]
    fn a_protocol_number_becomes_its_gesture() {
        assert_eq!(resolve(1), Ok(TitlebarGesture::DoubleClick));
        assert_eq!(resolve(2), Ok(TitlebarGesture::RightClick));
        assert_eq!(resolve(3), Ok(TitlebarGesture::MiddleClick));
    }

    /// A number the protocol does not define is not a gesture, and is not rounded to
    /// one: the dispatch posts `invalid_gesture` instead.
    #[test]
    fn an_unknown_gesture_is_not_a_click() {
        assert_eq!(Gesture::parse(0), Err(UnknownGesture { raw: 0 }));
        assert_eq!(Gesture::parse(4), Err(UnknownGesture { raw: 4 }));
        assert!(resolve(u32::MAX).is_err());
    }
}
