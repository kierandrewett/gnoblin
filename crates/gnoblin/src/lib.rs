//! The Rust SDK for Gnoblin plugins. A plugin depends on this crate alone.
//!
//! A plugin is an ordinary Rust crate built as a `cdylib`, which Gnoblin loads into the session. New to plugins? Start with
//! [Write a plugin](https://gnoblin.org/docs/write-a-plugin): it goes from an empty folder to a plugin that runs and reloads each
//! time you rebuild it. The examples (`examples/README.md` in the Gnoblin source) then show one part of the API each.
//!
//! ```no_run
//! // Cargo.toml: [lib] crate-type = ["cdylib"]
//! //             [dependencies] gnoblin = { path = "/path/to/gnoblin/crates/gnoblin" }
//! use gnoblin::std::prelude::*;
//!
//! #[gnoblin::main]
//! fn plugin(g: &gnoblin::Gnoblin) -> gnoblin::Result<()> {
//!     g.bind("Super+q", |g| -> gnoblin::Result<()> {
//!         if let Some(client) = g.clients()?.focused()? {
//!             client.close()?;
//!         }
//!         Ok(())
//!     })?;
//!     g.bind("Super+m", |g| g.spawn(["notify-send", "Gnoblin", "hello"]))?;
//!     Ok(())
//! }
//! ```
//!
//! Build it with `cargo build`, link `target/debug/libmyplugin.so` into `~/.config/gnoblin/plugins/`, and turn it on with
//! `myplugin { watch true }` in `config.kdl`: saving the file loads it, and each build after that reloads it. The build needs a
//! C compiler (the link stub of each library) and `panic = "unwind"`, which is Cargo's default.
//!
//! This crate holds safe wrappers over the installed `libgnoblin-core`, `libgnoblin-std` and `libgnoblin-services`, and never a
//! copy of them: the link is to the libraries the user has installed, so a compatible update changes what a plugin runs on
//! without recompiling it.
//!
//! ## What is where
//!
//! - [`Gnoblin`]: the root of the object model, which the entry function receives: `clients`, `outputs`, `input`, `session`,
//!   `process`, `timers` and the other services of the core. It also logs ([`Gnoblin::log`]), binds key chords
//!   ([`Gnoblin::bind`]) and keeps state across a reload ([`Gnoblin::keep_state`]). Every callback a plugin gives the root or a
//!   class of the model receives the root as its first argument, so no closure has to capture it.
//! - [`Client`], [`Output`] and the rest of the classes of the core, at the root of this crate. A listener (`on_*`) returns a
//!   [`Listener`] that stops when it is dropped: call [`Listener::keep`] to keep it for the life of the plugin.
//! - [`Result`] and [`Fail`]: what a call returns and how it fails. The failures of the core and of the std library all convert
//!   into [`Fail`] with `?`; [`Fail::code`] says why and [`Fail::target`] names the call.
//! - [`main`]: the attribute that marks the entry function. [`export`]: the attribute that makes a function an [`Export`], which
//!   the plugin registers with [`Gnoblin::export`] and a `call` shortcut in `config.kdl` or `gnoblinctl plugin call` runs by name.
//! - [`std`] (the default feature `std`): the desktop above the core: workspaces, layouts, styles, the scene and the policies.
//!   `use gnoblin::std::prelude::*;` brings the root's classes, the std library's classes and the members the std library adds
//!   to the core's classes into scope. Never write `use gnoblin::std;`: it shadows Rust's own `std`.
//! - [`services`] (the feature `services`): the desktop services, one module per service: the battery as
//!   [`services::power::Power`], audio as [`services::audio::Audio`], the privacy indicator as [`services::privacy::Privacy`],
//!   media players as [`services::media::Media`] and notifications as [`services::notifications::Notifications`].
//!   `use gnoblin::services::prelude::*;` brings the root's classes and `g.objects()?.services()?`, the handle a service is got
//!   from, into scope.
//!
//! A plugin that wants none of the desktop sets `default-features = false` on its `gnoblin` dependency: it links the core
//! library alone and never loads the std library. The services library is loaded only by a plugin built with the feature
//! `services`, and needs the core alone.

pub use gnoblin_core::*;
pub use gnoblin_macros::{export, main};

/// What a call of the SDK returns: a value, or the [`Fail`] that says why there is none. The failures of the core
/// ([`host::CoreError`]) and of the std library convert into it with `?`, so an entry function or a callback returns this.
pub type Result<T, E = Fail> = ::core::result::Result<T, E>;

/// The desktop library above the core: [`Workspace`](std::Workspace)s, layouts, transitions, styles, the scene, the window
/// frame and the policies, as classes with typed properties, methods and signals. A plugin brings what it uses into scope with
/// `use gnoblin::std::prelude::*;` or by name, `use gnoblin::std::{Workspace, Workspaces};`.
#[cfg(feature = "std")]
pub mod std {
    pub use gnoblin_std::*;

    /// The names a desktop plugin wants in scope: `use gnoblin::std::prelude::*;`.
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

/// The desktop services: what a bar reads from the rest of the system, one module per service (`gnoblin::services::power`). The
/// library depends on the core only, so a plugin that uses no std can use it. Its clients of system services run at process scope
/// and survive a reload.
///
/// ```no_run
/// use gnoblin::services::power::Power;
/// use gnoblin::services::prelude::*;
///
/// #[gnoblin::main]
/// fn plugin(g: &Gnoblin) -> gnoblin::Result<()> {
///     let power = Power::get(&g.objects()?.services()?)?;
///     power.on_changed(|g| g.log("the battery changed"))?.keep();
///     Ok(())
/// }
/// ```
#[cfg(feature = "services")]
pub mod services {
    pub use gnoblin_services::*;

    /// The names a plugin that uses services wants in scope: `use gnoblin::services::prelude::*;`.
    ///
    /// It brings this crate under the name `gnoblin`, so `#[gnoblin::main]` and `gnoblin::Result` work with nothing else imported,
    /// the classes of the core (`Gnoblin`, `Client`, ...), [`Result`](crate::Result) and [`ObjectsServicesExt`], whose `services()`
    /// gives the handle a service is got from: `Power::get(&g.objects()?.services()?)?`. A service's classes are imported from its
    /// module (`use gnoblin::services::power::Power;`).
    pub mod prelude {
        pub use crate as gnoblin;
        pub use gnoblin_core::*;
        pub use gnoblin_services::ObjectsServicesExt;

        pub use crate::Result;
    }
}
