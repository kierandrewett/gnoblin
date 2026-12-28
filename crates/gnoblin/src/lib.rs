//! The Rust SDK for Gnoblin plugins. A plugin depends on this crate alone.
//!
//! A plugin is an ordinary Rust crate built as a `cdylib`, which Gnoblin loads into the session. New to plugins? Start with
//! [Write a plugin](https://gnoblin.org/docs/write-a-plugin): it goes from an empty folder to a plugin that runs and reloads each
//! time you rebuild it. The [examples](https://github.com/kierandrewett/gnoblin/tree/main/examples) then show one part of the
//! API each.
//!
//! ```no_run
//! // Cargo.toml: [lib] crate-type = ["cdylib"], and `cargo add gnoblin`
//! use gnoblin::stdlib::prelude::*;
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
//! `myplugin true` in `config.kdl`: saving the file loads it, and each build after that reloads it. The build needs a
//! C compiler (the link stub of each library) and `panic = "unwind"`, which is Cargo's default. A build that writes no
//! `.so` is missing `crate-type = ["cdylib"]` under `[lib]`.
//!
//! This crate holds safe wrappers over the installed `libgnoblin-core`, `libgnoblin-std` and `libgnoblin-services`, and never a
//! copy of them: the link is to the libraries the user has installed, so a compatible update changes what a plugin runs on
//! without recompiling it.
//!
//! ## What is where
//!
//! - [`Gnoblin`]: the root of the object model, which the entry function receives: `clients`, `outputs`, `input`, `session`,
//!   `process`, `timers` and the other services of the core. It also logs ([`Gnoblin::log`], at a [`LogLevel`] with
//!   [`Gnoblin::log_at`]), binds key chords ([`Gnoblin::bind`]) and keeps state across a reload ([`Gnoblin::keep_state`]). Every
//!   callback a plugin gives the root or a class of the model receives the root as its first argument, so no closure has to
//!   capture it.
//! - [`Client`], [`Output`] and the rest of the classes of the core, at the root of this crate. They live in [`objects`] too. A
//!   listener (`on_*`) returns a [`Listener`] that stops when it is dropped: call [`Listener::keep`] to keep it for the life of the
//!   plugin.
//! - [`Result`] and [`Fail`]: what a call returns and how it fails. The failures of the core and of the std library all convert
//!   into [`Fail`] with `?`; [`Fail::code`] says why (an [`ErrorCode`], such as `not_found` or `already_exists`) and
//!   [`Fail::target`] names the call.
//! - [`main`]: the attribute that marks the entry function. [`export`]: the attribute that makes a function an [`Export`], which
//!   the plugin registers with [`Gnoblin::export`] and a `call` shortcut in `config.kdl` or `gnoblinctl plugin call` runs by name.
//! - [`stdlib`] (the default feature `stdlib`): the std library, the desktop above the core: workspaces, layouts, styles, the
//!   scene and the policies. `use gnoblin::stdlib::prelude::*;` brings the root's classes, the std library's classes and the
//!   members the std library adds to the core's classes into scope.
//! - [`services`] (the feature `services`): the desktop services, one module per service: the battery as
//!   [`services::power::Power`], audio as [`services::audio::Audio`], the privacy indicator as [`services::privacy::Privacy`],
//!   media players as [`services::media::Media`] and notifications as [`services::notifications::Notifications`].
//!   `use gnoblin::services::prelude::*;` brings the root's classes and `g.objects()?.services()?`, the handle a service is got
//!   from, into scope.
//!
//! A plugin that wants none of the desktop sets `default-features = false` on its `gnoblin` dependency: it links the core
//! library alone and never loads the std library. The services library is loaded only by a plugin built with the feature
//! `services`, and needs the core alone.
//!
//! [`Host`] (`g.host()`) is the layer under the classes. It reaches the compositor's node tree and the claims the classes do not
//! make, and each of its registrations returns a [`Subscription`]:
//!
//! - [`tree`]: nodes by id ([`tree::Node`], [`tree::NodeId`]), the windows and screens of the tree, their properties
//!   ([`tree::Value`]), effects and the pixels a plugin draws ([`tree::Pixels`]).
//! - [`input`]: what a claim of a pointer chord, a touchpad or touchscreen gesture, a hot corner or an input grab hands its callback
//!   ([`input::GestureEvent`], [`input::PointerDrag`], [`input::ChordEvent`]) and takes ([`input::GestureKind`],
//!   [`input::ScreenEdge`]).
//! - [`process`]: programs started with [`Host::command`] ([`process::Command`], [`process::Process`]).
//! - [`hooks`]: the calls that run inside the compositor, on its thread.
//!
//! A call of the host layer fails with a [`CoreError`], which converts into [`Fail`] with `?`.
//!
//! ## Threads
//!
//! Everything a plugin does happens on one thread, the plugin thread. A thread a plugin starts can hold a [`Poster`]
//! (`g.host().poster()`, which is both `Send` and `Sync`) to log and to post work back.
//!
//! ## Panics
//!
//! A panic inside a callback is caught where the callback meets the core, reported to the core's log with the generation,
//! and the next event is still delivered. A panic in the plugin's entry function fails the load with the message.

// The core API. Its files are shared with the workspace crate `gnoblin-core`, which the core's guest libraries build on (see
// `core_api.rs`); they name the parts below by the aliases at the end of this file.
pub mod blur;
mod callback;
pub mod config;
mod core_api;
mod error;
mod events;
// The schema's names, the typed node classes and the error kinds, rendered by `cargo xtask sdk-render`.
#[allow(dead_code, missing_docs, clippy::all)]
mod generated {
    include!("generated/core.rs");
}
mod gnoblin;
pub mod hooks;
pub mod input;
pub mod objects;
mod owned;
mod private;
pub mod process;
#[cfg(feature = "program")]
pub mod program;
mod stage;
mod sys;
mod timed;
pub mod tree;
mod value;
mod verbs;

#[cfg(feature = "services")]
pub mod services;
#[cfg(feature = "stdlib")]
pub mod stdlib;

#[doc(hidden)]
pub mod __private;

pub use core_api::*;
pub use gnoblin_macros::{export, main};

// What the shared files call the parts of this crate that are separate crates in the workspace.
#[cfg(feature = "program")]
use __private::bridge;
#[cfg(feature = "services")]
use __private::services_abi;
#[cfg(feature = "stdlib")]
use __private::std_abi;
use __private::{abi, object};
