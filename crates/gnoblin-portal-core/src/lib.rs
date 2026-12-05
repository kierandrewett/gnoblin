//! The portal dialog models.
//!
//! - [`model`]: interface names, typed payloads, and the dialog models (consent, the passphrase prompts of the keyring and
//!   polkit). Plain data, no drawing, no clock, no D-Bus. The compositor links this module for its negotiation types, and a
//!   dialog provider (the bundled `system-dialogs` plugin) draws from it.
//!
//! - [`negotiate`], [`outcome`] and [`queue`]: the half of the portal that decides which provider serves a request, how
//!   it ends and whether it is admitted. The compositor drives them for every request, and a UI provider that holds its
//!   own queue (`gnoblin-dialog-api`'s) uses the same rules, so both name them here and neither carries a copy.
//!
//! The crate names no UI, paint or text library (Gnoblin draws no UI): it names the primitive, schema and secret crates
//! only.

/// The dialog models and their state, independent of any renderer.
pub mod model;
/// Per-request negotiation: which provider serves a request, and the first terminal verdict wins.
pub mod negotiate;
/// What a provider or the built-in UI returns, and what the caller finally gets.
pub mod outcome;
/// Admission for built-in UI requests: queue caps, a per-app rate limit and the lock embargo.
pub mod queue;
/// The byte form dialogs, verdicts and keys take across the provider ABI.
pub mod wire;

pub use negotiate::{Effect, Event, InterfaceContract, Negotiation, PortalProvider, Stage};
pub use outcome::{CancelReason, PortalError, Verdict};
pub use queue::{Admission, Queue, Refusal};
