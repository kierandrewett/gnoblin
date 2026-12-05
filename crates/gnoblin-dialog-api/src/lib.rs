//! What the compositor and a dialog provider agree on, with no UI library in it (Gnoblin draws no UI).
//!
//! - [`provider::UiProvider`]: the trait a provider implements; the compositor queues and validates requests, routes input to
//!   the open dialog and composites the [`frame::Frame`] it hands back.
//! - [`frame::Frame`]: an opaque RGBA picture of the open dialog.
//! - [`style`]: the clamped look a dialog may be given ([`style::DialogStyle`]) and the light or dark scheme
//!   ([`style::DialogScheme`]).
//! - [`screens`]: what an open dialog is apart from its look: the keys, the focus, the arm delay and the typed text, so every
//!   provider keeps the same rules.
//! - [`queue::DialogQueue`]: a whole provider (one dialog on screen, a queue behind it, the verdict of each request) over a
//!   [`queue::Painter`], the one part a provider writes with its own UI library.
//! - `testing` (feature `testing`): a painter that draws plain rectangles, for the compositor's and the session's tests.

pub mod frame;
pub mod provider;
pub mod queue;
pub mod screens;
pub mod style;
#[cfg(feature = "testing")]
pub mod testing;
