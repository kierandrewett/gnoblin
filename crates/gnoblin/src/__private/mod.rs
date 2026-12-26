//! Not public API. The names here change without notice.
//!
//! This module holds what `#[gnoblin::main]` expands to call (the entry glue, re-exported from `private.rs`), the C declarations
//! of the three libraries' tables (`abi`, `std_abi`, `services_abi`), the client half of the object protocol (`object`) and the
//! program half of the plugin bridge (`bridge`, feature `program`).
//!
//! Each of those parts is also a workspace crate (`gnoblin-core-abi`, `gnoblin-std-abi`, `gnoblin-services-abi`,
//! `gnoblin-object`, `gnoblin-bridge-client`) that compiles the same files for the compositor's libraries and tools, which must
//! not depend on this crate because its build script links the libraries' stubs. The files name each part by an alias at the
//! crate root (`crate::abi`, `crate::object`), which is this module's part here and the other crate there.

pub use crate::private::*;

#[macro_use]
pub mod abi;
#[cfg(feature = "program")]
pub mod bridge;
pub mod object;
#[cfg(feature = "services")]
pub mod services_abi;
#[cfg(feature = "stdlib")]
pub mod std_abi;
