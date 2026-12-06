//! The services half of the Rust SDK for Gnoblin plugins: the optional library of desktop services.
//!
//! `gnoblin-core` is the compositor's machinery and `gnoblin-std` the desktop built on it; `gnoblin-services` is what a bar reads from
//! the rest of the system: the battery as [`Power`](power::Power), sound devices and their volumes as [`Audio`](audio::Audio), the
//! microphone and camera indicator as [`Privacy`](privacy::Privacy), media players as [`Media`](media::Media) and the notification
//! daemon as [`Notifications`](notifications::Notifications). Its classes are generated from the schema catalog. A plugin does not
//! name this crate: it depends on `gnoblin` with the feature `services`, which re-exports it as `gnoblin::services`, one module per
//! service (`gnoblin::services::power`). The library depends on the core only, so a plugin that uses the core alone can read the
//! battery without loading std. The [services library](https://gnoblin.org/docs/services/overview) page shows how every service works.
//!
//! This crate holds `extern` declarations of the installed `libgnoblin-services` and the typed classes of its catalog, and never a copy
//! of the library: the link is to the library the user has installed, and the process maps the chain plugin ->
//! `libgnoblin-services.so.1` -> `libgnoblin-core.so.1`, once each. `gnoblin-services-abi` is the contract.
//!
//! ```text
//! use gnoblin::services::prelude::*;
//! use gnoblin::services::power::Power;
//!
//! #[gnoblin::main]
//! fn main(g: &Gnoblin) -> gnoblin::Result<()> {
//!     let power = Power::get(&g.objects()?.services()?)?;
//!     power.on_changed(|g| g.log("the battery changed"))?.keep();
//!     Ok(())
//! }
//! ```
//!
//! ## Threads, panics and reloads
//!
//! As for the core SDK: everything happens on the plugin thread, a panic in a callback is caught where the callback meets the library,
//! and a handle that outlives its generation fails with `invalid_state`. The library never calls a callback inside a call you made:
//! a change is told from the next turn of the dispatch. The library's clients of system services do not belong to a generation: a
//! reload keeps them, and the new generation reads what they already know.

pub mod objects;
mod sys;

pub use gnoblin_object::typed::{Listener, Octets};
pub use gnoblin_object::{Fail, Res, Timing, Val};
pub use objects::*;

/// The services ABI major version this SDK was built for. A library of another major refuses the SDK's first call.
pub const ABI_MAJOR: u32 = gnoblin_services_abi::ABI_MAJOR;

/// The services ABI minor version this SDK was built against.
pub const ABI_MINOR: u32 = gnoblin_services_abi::ABI_MINOR;

/// The ABI version of the installed services library, as `(major, minor, patch)`. Needs the library to be loaded, which it is inside a
/// plugin that uses services.
pub fn installed_abi() -> (u32, u32, u32) {
    objects::installed_abi()
}
