//! The C ABI between a plugin and `libgnoblin-core`.
//!
//! Rust has no stable ABI, so the boundary is plain C: `#[repr(C)]` types, integer error codes, and one versioned table
//! of function pointers (`GnoblinApi`) behind four exported symbols (`exports.txt`). Everything else is reached through
//! the table, so a function added in a later minor is invisible to a plugin built against an earlier one instead of
//! changing whether it loads. This crate is the code of that contract.
//!
//! The crate holds declarations and no behaviour. It is the one place the ABI is written down:
//!
//! - [`types`]: the structs, constants, callbacks and exports.
//! - [`reflect`]: the same declarations as data (layouts, offsets, signatures). `cargo xtask abi-check` compares it with
//!   `abi.lock`, and `cargo xtask abi-header` renders it as `include/gnoblin/core.h`. There is no `cbindgen`: the
//!   layouts are what rustc computed, so a generator that read source text could disagree with the compiler.
//! - `build_support` (feature `build-support`): what a `build.rs` calls to link the core without building it first.
//!
//! ## One source, two crates
//!
//! A plugin compiles these declarations as part of the published `gnoblin` crate, so the files are in
//! `crates/gnoblin/src/__private/abi` and this crate (`publish = false`) compiles the same files for the core library, the
//! plugin host and the tools, which must not depend on `gnoblin`: its build script links the core's stub. The files name
//! the declarations `crate::abi`, which is this crate's root here and a module of `gnoblin` there. The catalog of
//! `gnoblin.model` (`schema/`) and `abi.lock` stay beside this crate: no plugin reads them.
//!
//! ## Versioning
//!
//! [`ABI_MAJOR`] is the SONAME major. Within a major the ABI only grows: fields are appended to `GnoblinApi`, new constants
//! and exports are added, nothing is moved, retyped or removed. `abi.lock` enforces that in CI. The ABI is unstable until
//! 0.2.0 ships; the lock's `released` line records where the freeze starts.
//!
//! The `gnoblin` crate carries the Gnoblin version, not the ABI version. A change of [`ABI_MAJOR`] comes with a breaking
//! version of it (the minor while Gnoblin is 0.x), which `cargo xtask sdk-check` holds; a breaking change to the Rust API
//! alone leaves the ABI major as it is.

/// What the shared source calls these declarations.
use crate as abi;

#[macro_use]
#[path = "../../gnoblin/src/__private/abi/macros.rs"]
mod macros;

#[path = "../../gnoblin/src/__private/abi/library.rs"]
mod library;
#[path = "../../gnoblin/src/__private/abi/reflect.rs"]
pub mod reflect;
#[path = "../../gnoblin/src/__private/abi/types.rs"]
pub mod types;

#[cfg(feature = "build-support")]
#[path = "../../gnoblin/src/__private/build_support.rs"]
pub mod build_support;

pub use self::types::*;
pub use library::*;

/// The absolute path of the `gnoblin.model` catalog (`schema/`) this crate was compiled from. The generator renders the typed
/// API and the core's static catalog from it.
pub const SCHEMA_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/schema");
