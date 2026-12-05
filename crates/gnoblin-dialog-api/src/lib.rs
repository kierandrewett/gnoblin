//! What the compositor and a dialog provider agree on, with no UI library in it (Gnoblin draws no UI).
//!
//! - [`provider::UiProvider`]: the trait a provider implements; the compositor queues and validates requests, routes input to
//!   the open dialog and composites the [`frame::Frame`] it hands back.
//! - [`frame::Frame`]: an opaque RGBA picture of the open dialog.
//! - [`style`]: the clamped look a dialog may be given ([`style::DialogStyle`]) and the light or dark scheme
//!   ([`style::DialogScheme`]).

pub mod frame;
pub mod provider;
pub mod style;
