//! The program half of the Gnoblin plugin bridge.
//!
//! A program plugin (a Python or Node module, a Rust binary) runs in a process of its own. The compositor starts it with one end of a
//! socket as descriptor 3 ([`wire::FD_VARIABLE`]) and its name ([`wire::NAME_VARIABLE`]); this crate serves the plugin API's function
//! table (`GnoblinApi`) and the object tables of `gnoblin.model`, `gnoblin.std` and `gnoblin.services` over that socket, so the Rust
//! SDK built with its `program` feature runs unchanged and no copy of `libgnoblin-core` is loaded. `DESIGN.md` beside this crate has
//! the protocol, the lifecycle and the ways it fails.
//!
//! A plugin author never names this crate: `gnoblin::program` connects, runs the entry function and turns the loop.
//!
//! - [`connect`] says hello and takes the generation the host made: the context every call carries.
//! - [`ready`] tells the host the entry function finished, which commits the generation.
//! - [`dispatch`] runs what the host sent; [`wake_fd`] says when there is something to run, for an event loop of the program's own.
//! - [`exports`] are the functions the SDK's `sys` layer calls in place of the libraries' exports.
//!
//! [`wire`] and [`raw`] are shared with the compositor's half (`gnoblin-core-impl`'s `bridge`).

mod client;
pub mod exports;
mod object;
pub mod raw;
mod table;
pub mod wire;

pub use client::{connect, dispatch, ready, stopped, wake_fd};
