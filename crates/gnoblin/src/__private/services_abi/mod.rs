//! The C ABI between a plugin and `libgnoblin-services` (feature `services`). `gnoblin-services-abi` compiles the same files and
//! documents the contract.

mod library;
pub mod types;

pub use library::*;
pub use types::*;
