//! Animation: easing curves, staged writes, the transaction every transition goes through, and the transition engine.
//!
//! The transitions of the removed TypeScript library were the reference. The compositor plays the animations; the library decides which writes are
//! timed, how they are paced (the five CSS curves, sampled 33 times), which `tween` node they join, and what ended. A transition is
//! begun, committed and aborted through `transaction.rs`, whichever way it was asked for (the C table, the object protocol, the
//! library's own policies); `table.rs` and `objects.rs` only translate their arguments.

pub(crate) mod easing;
pub(crate) mod engine;
pub(crate) mod objects;
pub(crate) mod staging;
pub(crate) mod table;
pub(crate) mod transaction;
