//! The C ABI between a plugin and `libgnoblin-core`: `#[repr(C)]` types, integer error codes and one versioned table of function
//! pointers (`GnoblinApi`) behind four exported symbols (`exports.txt`). `gnoblin-core-abi` compiles the same files and documents
//! the contract.

#[macro_use]
mod macros;

mod library;
pub mod reflect;
pub mod types;

pub use library::*;
pub use types::*;
