//! The std library, the desktop above the core: [`Workspace`]s, [`Layout`]s, [`Transition`]s, styles, the scene, the window frame
//! and the policies that share workspaces between outputs, as classes with typed properties, methods and signals (the default
//! feature `stdlib`). A plugin brings what it uses into scope with `use gnoblin::stdlib::prelude::*;` or by name,
//! `use gnoblin::stdlib::{Workspace, Workspaces};`. A plugin built without the feature links the core alone and never loads the
//! std library.
//!
//! The module holds `extern` declarations of the installed `libgnoblin-std` and the typed classes of its object model, and never a
//! copy of the library: the link is to the library the user has installed, so a compatible update changes what a plugin runs on without
//! recompiling it. The process then maps the chain plugin -> `libgnoblin-std.so.1` -> `libgnoblin-core.so.1`, once each.
//!
//! ## What is where
//!
//! - The classes of the std model (`Workspace`, `Workspaces`, `MasterStackLayout`, `Transition`, `ClientStyle`, `Scene`, ...)
//!   are here and in [`objects`]. `gnoblin.objects()?.std()?` is the handle they are made from.
//! - The members the library adds to the core's classes (`gnoblin.workspaces()`, `client.workspace()`, `client.style()`) are the
//!   extension traits of [`objects`], which [`prelude`] brings in.
//! - [`Error`] and [`Result`]: the failure of a call of the library as a Rust type. It converts into [`Fail`] with `?`.
//!
//! ## Threads, panics and reloads
//!
//! As for the core: everything happens on the plugin thread, a panic in a callback is caught where the callback meets the library,
//! and a handle that outlives its generation fails with `invalid_state`. The library never calls a callback inside a call you made:
//! a change is announced from the next turn of the dispatch, with the other events of that turn.

mod api;
mod error;
pub mod objects;
mod sys;

pub use crate::object::typed::{Listener, Octets};
pub use crate::object::{ErrorCode, Fail, FailKind, Timing, Val};
pub use error::{Error, ErrorKind, Result};
pub use objects::*;

/// The std ABI major version this SDK was built for. A library of another major refuses to load the plugin's `open`.
pub const ABI_MAJOR: u32 = crate::std_abi::ABI_MAJOR;

/// The std ABI minor version this SDK was built against.
pub const ABI_MINOR: u32 = crate::std_abi::ABI_MINOR;

/// The ABI version of the installed std library, as `(major, minor, patch)`. Needs the library to be loaded, which it is inside a
/// std plugin.
pub fn installed_abi() -> (u32, u32, u32) {
    api::Std::installed_abi()
}

/// The names a desktop plugin wants in scope: `use gnoblin::stdlib::prelude::*;`.
///
/// It brings this crate under the name `gnoblin`, so `#[gnoblin::main]` and `gnoblin::Result` work with nothing else
/// imported, the classes of the core (`Gnoblin`, `Client`, `Output`, ...), the classes of the std library, [`Result`](crate::Result),
/// and the members the std library adds to the core's classes: `g.workspaces()?`, `g.request_transition(..)`,
/// `outputs.profiles()?`, `context.active_display()?`, `clients.style()?`, `client.workspace()?`, `output.show(..)`.
///
/// Both libraries have a class named `Objects` (the handle the classes are made from) and a few more; the prelude brings both
/// and a use of such a name needs its path (`gnoblin::Objects`, `gnoblin::stdlib::Objects`).
#[allow(ambiguous_glob_reexports)] // both libraries name a few classes alike; a use of one names its path
pub mod prelude {
    pub use crate as gnoblin;
    pub use crate::core_api::*;
    #[cfg(feature = "program")]
    pub use crate::program;
    pub use crate::stdlib::objects::*;
    pub use crate::{config, hooks, objects};

    pub use crate::Result;
    pub use crate::stdlib::ErrorKind;
}
