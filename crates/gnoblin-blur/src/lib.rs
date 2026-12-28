//! The blur program, as the renderers and the tools read it.
//!
//! A plugin compiles the program as `gnoblin::blur`, part of the published SDK, so the file is `crates/gnoblin/src/blur.rs` and
//! this crate (`publish = false`) compiles the same file for the compositor's renderers (the blur of a `filter` runs it) and the
//! tests, which must not depend on `gnoblin`: its build script links the core's stub. There is one program and one copy of its
//! source.

#[path = "../../gnoblin/src/blur.rs"]
mod blur;

pub use blur::*;
