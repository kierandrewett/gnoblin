//! The egui layer of the portal dialogs.
//!
//! - [`ui`]: the [`ui::DialogUi`] trait each dialog kind implements, the
//!   [`ui::DialogFrame`] that runs egui frames for it, and the translation from
//!   compositor keys and pointers into egui input.
//! - [`paint`]: the headless CPU painter for egui output.
//! - [`style`]: a clamped dialog style applied to egui.
//!
//! The dialog models come from `gnoblin-portal-core`, and the provider seam, the frame and the clamped style from
//! `gnoblin-dialog-api` (which names no UI library, so the compositor depends on it and not on this crate). Every
//! dialog screen crate (`gnoblin-portal-consent`, `-filechooser`, `-appchooser`) depends on this crate and implements
//! [`ui::DialogUi`].

/// Painting helpers that turn egui output into frame pixels.
pub mod paint;
/// A clamped dialog style applied to egui.
pub mod style;
/// The egui dialog frame and the trait every dialog kind implements.
pub mod ui;
