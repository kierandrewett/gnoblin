//! Native hot reload: the protocol that replaces one plugin's running `.so` with a freshly built one, and the handles around it.
//!
//! - [`NativePlugin`] is the host thread's side, one per plugin: it owns the module path and the
//!   [`Lifecycle`](crate::lifecycle::Lifecycle) that runs a reload in the one order that is correct. **Stage**: the library is
//!   copied to a private path and opened, and the new generation's `init` runs while the old generation still serves; whatever
//!   the new `init` registers, claims, spawns or writes is held back. **Commit**: the old generation's shutdown hooks run, the new
//!   generation takes over (the old claims are released and the new ones sent behind the releases in one transaction), and the old
//!   generation retires: its registrations are removed, every later call from its code is refused with `E_RETIRED`, and its
//!   library stays mapped on the bounded retire list. **Abandon**: any failure before the old generation's first shutdown hook (no
//!   file, a file that is not a plugin, a wrong ABI, a failing or panicking `init`, a full retire list, an `init` past its budget)
//!   leaves the old generation exactly as it was and leaves nothing of the new one behind. Every other plugin is untouched
//!   throughout.
//! - [`ReloadController`] is what everything else holds, one per plugin: the host's `config.kdl` watch, the file watcher, the
//!   plugin itself (`request_reload`). It is a cheap, thread-safe handle; asking never blocks and never runs a reload, because a
//!   reload runs on the host thread between dispatches ([`NativePlugin::serve_requests`]). It also carries what
//!   `gnoblinctl plugin list` shows: the running generation, what the last reload did, and the last failed build.
//! - [`BuildStep`] is the optional developer loop around it: it runs `cargo build` for a plugin project and reports a failure
//!   (the compiler's stderr) to the log and the controller without touching the running generation, and [`ModuleWatch`]
//!   turns a changed `.so` into a request. The compositor never runs cargo.

mod build;
mod controller;
mod native_plugin;
mod watch;

pub use build::{BuildFailure, BuildStep, Built};
pub use controller::{ReloadController, ReloadRecord, ReloadStatus, ReloadTrigger};
pub use native_plugin::{NativePlugin, ReloadError, ReloadFailure, Reloaded};
pub use watch::ModuleWatch;
