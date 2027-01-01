//! The core API of the Rust plugin SDK, for the core library's guests in the workspace.
//!
//! `libgnoblin-std` and `libgnoblin-services` run inside a plugin's process and reach the installed core the way a plugin does,
//! through the safe core API and its handle on the generation (`private::gnoblin_for`). They cannot depend on `gnoblin` itself:
//! Cargo unifies features within one build, so any workspace member that uses `gnoblin` with its default features would turn on
//! `stdlib` for it, and `libgnoblin-std` would link the stub of itself. This crate (`publish = false`) compiles the same files as the
//! root of `gnoblin` (`crates/gnoblin/src`) without `stdlib` and `services`, so it links the core's stub and nothing else.
//!
//! The files name the declarations of the ABI `crate::abi`, the client of the object protocol `crate::object` and the program
//! bridge `crate::bridge`. Here they are the workspace crates `gnoblin-core-abi`, `gnoblin-object` and `gnoblin-bridge-client`, so
//! the libraries pass this crate's values to those crates' functions. In `gnoblin` they are private modules.
//!
//! A plugin author never names this crate; the documentation of the API is `gnoblin`'s.

/// What the shared source calls the crates under it.
use gnoblin_blur as blur;
#[cfg(feature = "program")]
use gnoblin_bridge_client as bridge;
use gnoblin_core_abi as abi;
use gnoblin_object as object;

#[path = "../../gnoblin/src/callback.rs"]
mod callback;
#[path = "../../gnoblin/src/config.rs"]
pub mod config;
#[path = "../../gnoblin/src/core_api.rs"]
mod core_api;
#[path = "../../gnoblin/src/error.rs"]
mod error;
#[path = "../../gnoblin/src/events.rs"]
mod events;
#[allow(dead_code, missing_docs, clippy::all)]
mod generated {
    include!("../../gnoblin/src/generated/core.rs");
}
#[path = "../../gnoblin/src/gnoblin.rs"]
mod gnoblin;
#[path = "../../gnoblin/src/hooks.rs"]
pub mod hooks;
#[path = "../../gnoblin/src/input.rs"]
pub mod input;
#[path = "../../gnoblin/src/objects.rs"]
pub mod objects;
#[path = "../../gnoblin/src/owned.rs"]
mod owned;
#[path = "../../gnoblin/src/process.rs"]
pub mod process;
#[cfg(feature = "program")]
#[path = "../../gnoblin/src/program.rs"]
pub mod program;
#[path = "../../gnoblin/src/stage.rs"]
mod stage;
#[path = "../../gnoblin/src/sys.rs"]
mod sys;
#[path = "../../gnoblin/src/timed.rs"]
mod timed;
#[path = "../../gnoblin/src/tree.rs"]
pub mod tree;
#[path = "../../gnoblin/src/value.rs"]
mod value;
#[path = "../../gnoblin/src/verbs.rs"]
mod verbs;

#[doc(hidden)]
#[path = "../../gnoblin/src/private.rs"]
pub mod private;

/// Not public API: the names the entry glue refers to.
#[doc(hidden)]
pub use private as __private;

pub use core_api::*;
