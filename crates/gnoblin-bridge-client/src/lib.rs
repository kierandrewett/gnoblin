//! The program half of the Gnoblin plugin bridge.
//!
//! A program plugin (a Python or Node module, a Rust binary) runs in a process of its own. The compositor starts it with one end of a
//! socket as descriptor 3 ([`wire::FD_VARIABLE`]) and its name ([`wire::NAME_VARIABLE`]); this crate serves the plugin API's function
//! table (`GnoblinApi`) and the object tables of `gnoblin.model`, `gnoblin.std` and `gnoblin.services` over that socket, so the Rust
//! SDK built with its `program` feature runs unchanged and no copy of `libgnoblin-core` is loaded. `DESIGN.md` beside this crate has
//! the protocol, the lifecycle and the ways it fails.
//!
//! A program plugin compiles this code as part of the published `gnoblin` crate (feature `program`), so the files are in
//! `crates/gnoblin/src/__private/bridge`; this crate (`publish = false`) compiles the same files for the compositor's half
//! (`gnoblin-core-impl`'s `bridge`, which shares [`wire`] and [`raw`]) and the language bindings. The files name this crate
//! `crate::bridge` and the ABI `crate::abi`.
//!
//! - [`connect`] says hello and takes the generation the host made: the context every call carries.
//! - [`ready`] tells the host the entry function finished, which commits the generation.
//! - [`dispatch`] runs what the host sent; [`wake_fd`] says when there is something to run, for an event loop of the program's own.
//! - [`exports`] are the functions the SDK's `sys` layer calls in place of the libraries' exports.

/// What the shared source calls this crate and the ABI.
use crate as bridge;
use gnoblin_core_abi as abi;

#[path = "../../gnoblin/src/__private/bridge/client.rs"]
mod client;
#[path = "../../gnoblin/src/__private/bridge/exports.rs"]
pub mod exports;
#[path = "../../gnoblin/src/__private/bridge/object.rs"]
mod object;
#[path = "../../gnoblin/src/__private/bridge/raw.rs"]
pub mod raw;
#[path = "../../gnoblin/src/__private/bridge/table.rs"]
mod table;
#[path = "../../gnoblin/src/__private/bridge/wire.rs"]
pub mod wire;

pub use client::{connect, dispatch, ready, stopped, wake_fd};
