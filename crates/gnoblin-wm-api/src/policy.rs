//! The one policy choice a window-manager provider is asked about: whether a window that has just mapped may take focus.
//!
//! The compositor decides none of this itself: with no plugin no window takes focus, and a plugin decides with its own
//! settings (std's focus policy, set from the bundled `window-state` plugin's block).

/// Whether a window that has just mapped may take focus.
///
/// An activation request with a valid token does not depend on it: those are decided by the caller.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NewWindowFocus {
    /// A new window may take focus.
    Allow,
    /// A new window takes focus when nothing is focused, or when it is a transient child of the focused
    /// window. Otherwise it is left unfocused, so it cannot steal focus from a window that has it.
    #[default]
    Prevent,
}

impl NewWindowFocus {
    /// The choice a name from [`NewWindowFocus::name`] says.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Allow, Self::Prevent]
            .into_iter()
            .find(|candidate| candidate.name() == name)
    }

    /// The name of the choice.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Prevent => "prevent",
        }
    }
}
