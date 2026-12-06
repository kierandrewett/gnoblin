//! The std half of the Rust SDK for Gnoblin plugins: the optional desktop library.
//!
//! `gnoblin-core` is the machinery: the clients, outputs and input of the compositor. `gnoblin-std` is the desktop built on it:
//! [`Workspace`]s, [`Layout`]s, [`Transition`]s, styles, the scene, the window frame and the policies that share workspaces between
//! outputs, as classes with typed properties, methods and signals. A plugin does not name this crate: it depends on `gnoblin`, which
//! re-exports it as `gnoblin::std` (the default feature `std`) and has the prelude a desktop plugin writes,
//! `use gnoblin::std::prelude::*;`. A plugin built without the feature links the core alone and never loads the std library.
//! [Write a plugin](https://gnoblin.org/docs/write-a-plugin) and the `gnoblin` crate's documentation are where a plugin author starts.
//!
//! This crate holds `extern` declarations of the installed `libgnoblin-std` and the typed classes of its object model, and never a
//! copy of the library: the link is to the library the user has installed, so a compatible update changes what a plugin runs on without
//! recompiling it. The process then maps the chain plugin -> `libgnoblin-std.so.1` -> `libgnoblin-core.so.1`, once each.
//! `gnoblin-std-abi` is the contract.
//!
//! ## What is where
//!
//! - The classes of the std model (`Workspace`, `Workspaces`, `MasterStackLayout`, `Transition`, `ClientStyle`, `Scene`, ...)
//!   are at the root of this crate and in [`objects`]. `gnoblin.objects()?.std()?` is the handle they are made from.
//! - The members the library adds to the core's classes (`gnoblin.workspaces()`, `client.workspace()`, `client.style()`) are the
//!   extension traits of [`objects`], which `gnoblin::std::prelude` brings in.
//! - [`Error`] and [`Result`]: the failure of a call of the library as a Rust type. It converts into the core's `Fail` with `?`.
//!
//! ## Threads, panics and reloads
//!
//! As for the core SDK: everything happens on the plugin thread, a panic in a callback is caught where the callback meets the library,
//! and a handle that outlives its generation fails with `invalid_state`. The library never calls a callback inside a call you made:
//! a change is announced from the next turn of the dispatch, with the other events of that turn.

mod api;
mod error;
pub mod objects;
mod sys;

pub use error::{Error, ErrorKind, Result};
pub use gnoblin_object::typed::{Listener, Octets};
pub use gnoblin_object::{Fail, Res, Timing, Val};
pub use objects::*;

/// The std ABI major version this SDK was built for. A library of another major refuses to load the plugin's `open`.
pub const ABI_MAJOR: u32 = gnoblin_std_abi::ABI_MAJOR;

/// The std ABI minor version this SDK was built against.
pub const ABI_MINOR: u32 = gnoblin_std_abi::ABI_MINOR;

/// The ABI version of the installed std library, as `(major, minor, patch)`. Needs the library to be loaded, which it is inside a
/// std plugin.
pub fn installed_abi() -> (u32, u32, u32) {
    api::Std::installed_abi()
}
