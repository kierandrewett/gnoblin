//! The Rust SDK for Gnoblin shells. A shell depends on this crate alone.
//!
//! A shell is an ordinary Rust crate built as a `cdylib`. This crate holds safe wrappers over the installed `libgnoblin-core`
//! and `libgnoblin-std` and never a copy of them: the link is to the libraries the user has installed, so a compatible update
//! changes what a shell runs on without recompiling it.
//!
//! ```no_run
//! // Cargo.toml: [lib] crate-type = ["cdylib"]   [dependencies] gnoblin = "0.2"
//! use gnoblin::std::prelude::*;
//!
//! #[gnoblin::main]
//! fn shell(g: &gnoblin::Gnoblin) -> gnoblin::Result<()> {
//!     g.bind("Super+q", move || -> gnoblin::Result<()> {
//!         if let Some(client) = g.clients()?.focused()? {
//!             client.close()?;
//!         }
//!         Ok(())
//!     })?;
//!     g.bind("Super+m", move || {
//!         g.spawn(&["notify-send".to_owned(), "Gnoblin".to_owned(), "hello".to_owned()], None)
//!     })?;
//!     Ok(())
//! }
//! ```
//!
//! Build it with `cargo build` and run it with `gnoblin ./target/debug/libmyshell.so`. The build needs a C compiler (the link
//! stub of each library) and `panic = "unwind"`, which is Cargo's default.
//!
//! ## What is where
//!
//! - [`Gnoblin`]: the root of the object model, which the entry function receives: `clients`, `outputs`, `input`, `session`,
//!   `process` and the other services of the core. It also logs ([`Gnoblin::log`]), binds key chords ([`Gnoblin::bind`]) and keeps
//!   state across a reload ([`Gnoblin::keep_state`]). Every callback a shell gives the root or a class of the model receives the
//!   root as its first argument, so no closure has to capture it.
//! - [`Client`], [`Output`] and the rest of the classes of the core, at the root of this crate.
//! - [`Result`] and [`Fail`]: what a call returns and how it fails. The failures of the core and of the std library all convert
//!   into [`Fail`] with `?`.
//! - [`main`]: the attribute that marks the entry function.
//! - [`std`] (the default feature `std`): the desktop above the core: workspaces, layouts, styles, the scene and the policies.
//!   `use gnoblin::std::prelude::*;` brings the root's classes, the std library's classes and the members the std library adds
//!   to the core's classes into scope. Never write `use gnoblin::std;`: it shadows Rust's own `std`.
//!
//! A shell that wants none of the desktop builds with `gnoblin = { version = "0.2", default-features = false }`: it links the
//! core library alone and never loads the std library.

pub use gnoblin_core::*;
pub use gnoblin_macros::main;

/// What a call of the SDK returns: a value, or the [`Fail`] that says why there is none. The failures of the core
/// ([`host::CoreError`]) and of the std library convert into it with `?`, so an entry function or a callback returns this.
pub type Result<T, E = Fail> = ::core::result::Result<T, E>;

/// The desktop library above the core: [`Workspace`](std::Workspace)s, layouts, transitions, styles, the scene, the window
/// frame and the policies, as classes with typed properties, methods and signals. A shell brings what it uses into scope with
/// `use gnoblin::std::prelude::*;` or by name, `use gnoblin::std::{Workspace, Workspaces};`.
#[cfg(feature = "std")]
pub mod std {
    pub use gnoblin_std::*;

    /// The names a desktop shell wants in scope: `use gnoblin::std::prelude::*;`.
    ///
    /// It brings this crate under the name `gnoblin`, so `#[gnoblin::main]` and `gnoblin::Result` work with nothing else
    /// imported, the classes of the core (`Gnoblin`, `Client`, `Output`, ...), the classes of the std library, [`Result`](crate::Result),
    /// and the members the std library adds to the core's classes: `g.workspaces()?`, `g.request_transition(..)`,
    /// `outputs.profiles()?`, `context.active_display()?`, `clients.style()?`, `client.workspace()?`, `output.show(..)`.
    ///
    /// Both libraries have a class named `Objects` (the handle the classes are made from) and a few more; the prelude brings both
    /// and a use of such a name needs its path (`gnoblin::Objects`, `gnoblin::std::Objects`).
    #[allow(ambiguous_glob_reexports)] // both libraries name a few classes alike; a use of one names its path
    pub mod prelude {
        pub use crate as gnoblin;
        pub use gnoblin_core::*;
        pub use gnoblin_std::objects::*;

        pub use crate::Result;
        pub use gnoblin_std::ErrorKind;
    }
}
