//! The session's colour scheme, as a style query selects on it.
//!
//! A `style_query` may name `scheme`, `dark` or `light`: the colour scheme the session tells its applications (`gnoblin.appearance` of
//! the core). `prefer-dark` is `dark`; `default` and `prefer-light` are `light`, because `default` states no preference and an
//! application with none to follow draws light. The scheme is the session's and not a window's, so a window matches a query that names
//! it whenever the session does.
//!
//! The library follows the appearance from the first selection that names `scheme`, and not before: a plugin that styles nothing by it
//! never asks the core for its connection to the compositor. It reads the scheme once and listens for the core's `color_scheme`
//! change, which the core tells from a turn of its own. A change restyles every window the next turn: each window's layers are worked out
//! again, and a selection that named the other scheme drops out of them, so the style it set comes off with no code of the plugin's.

use gnoblin_core::host::LogLevel;
use gnoblin_core::{ColorScheme, Gnoblin};
use gnoblin_std_abi as abi;

use crate::state::{self, State};

/// The word a style query uses for what the appearance prefers.
fn word(scheme: ColorScheme) -> &'static str {
    match scheme {
        ColorScheme::PreferDark => "dark",
        ColorScheme::Default | ColorScheme::PreferLight => "light",
    }
}

impl State {
    /// Starts following the appearance, once for the generation: a style that selects on `scheme` is about to exist. Without the core's
    /// appearance the scheme stays `light`, which is said once.
    pub(crate) fn follow_scheme(&mut self) {
        if std::mem::replace(&mut self.scheme_followed, true) {
            return;
        }
        match self.watch_appearance() {
            Ok(scheme) => self.scheme = scheme,
            Err(why) => self.g.log_at(
                LogLevel::Warn,
                &format!("gnoblin-std: a style selects on `scheme` and the colour scheme cannot be followed, so it stays `light`: {why}"),
            ),
        }
    }

    /// Listens for the core's colour scheme and answers what it is now.
    fn watch_appearance(&self) -> Result<&'static str, String> {
        let ctx = self.ctx;
        let words = |error: &dyn std::fmt::Display| error.to_string();
        let objects = self.g.objects().map_err(|error| words(&error))?;
        let appearance = Gnoblin::get(&objects)
            .and_then(|model| model.appearance())
            .map_err(|error| words(&error))?;
        // The registration stays until the generation ends, which is as long as the state it tells.
        appearance
            .on_color_scheme_changed(move |_, scheme| {
                if let Some(std) = state::find(ctx) {
                    crate::events::handle(&std, |st| st.scheme_changed(word(scheme)));
                }
            })
            .map_err(|error| words(&error))?
            .keep();
        appearance.color_scheme().map(word).map_err(|error| words(&error))
    }

    /// The colour scheme changed: every window's style is worked out again, and the selections that hold windows by it tell their listeners.
    pub(crate) fn scheme_changed(&mut self, scheme: &'static str) {
        if self.scheme == scheme {
            return;
        }
        self.scheme = scheme;
        self.style_changed();
        for client in self.clients.clone() {
            self.recompute(abi::STD_COLLECTION_CLIENTS, client);
        }
    }
}
