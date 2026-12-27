//! The program half of the plugin bridge (feature `program`): the plugin API's function table and the object tables, served over the
//! socket the compositor gives a program plugin, so no copy of `libgnoblin-core` is loaded. `gnoblin::program` connects, runs the entry
//! function and turns the loop; `DESIGN.md` beside `gnoblin-bridge-client` has the protocol.
//!
//! The files are shared with `gnoblin-bridge-client`, which compiles them for the compositor's half and the language bindings: they
//! name this module `crate::bridge`.

mod client;
pub mod exports;
mod object;
pub mod raw;
mod table;
pub mod wire;

pub use client::{connect, dispatch, ready, stopped, wake_fd};
