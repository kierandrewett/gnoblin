//! The desktop services (the feature `services`): what a bar reads from the rest of the system, one module per service. The
//! battery is [`Power`](power::Power), sound devices and their volumes are [`Audio`](audio::Audio), the microphone and camera
//! indicator is [`Privacy`](privacy::Privacy), media players are [`Media`](media::Media) and the notification daemon is
//! [`Notifications`](notifications::Notifications). The classes are generated from the schema catalog. The library depends on the
//! core only, so a plugin that uses no std can read the battery without loading std. The
//! [services library](https://gnoblin.org/docs/services/overview) page shows how every service works.
//!
//! The module holds `extern` declarations of the installed `libgnoblin-services` and the typed classes of its catalog, and never a copy
//! of the library: the link is to the library the user has installed, and the process maps the chain plugin ->
//! `libgnoblin-services.so.1` -> `libgnoblin-core.so.1`, once each.
//!
//! ```no_run
//! use gnoblin::services::power::Power;
//! use gnoblin::services::prelude::*;
//!
//! #[gnoblin::main]
//! fn plugin(g: &Gnoblin) -> gnoblin::Result<()> {
//!     let power = Power::get(&g.objects()?.services()?)?;
//!     power.on_changed(|g| g.log("the battery changed"))?.keep();
//!     Ok(())
//! }
//! ```
//!
//! ## Threads, panics and reloads
//!
//! As for the core: everything happens on the plugin thread, a panic in a callback is caught where the callback meets the library,
//! and a handle that outlives its generation fails with `invalid_state`. The library never calls a callback inside a call you made:
//! a change is told from the next turn of the dispatch. The library's clients of system services do not belong to a generation: a
//! reload keeps them, and the new generation reads what they already know.

pub mod objects;
mod sys;

pub use crate::object::typed::{Listener, Octets};
pub use crate::object::{Fail, Timing, Val};
pub use objects::*;

/// The services ABI major version this SDK was built for. A library of another major refuses the SDK's first call.
pub const ABI_MAJOR: u32 = crate::services_abi::ABI_MAJOR;

/// The services ABI minor version this SDK was built against.
pub const ABI_MINOR: u32 = crate::services_abi::ABI_MINOR;

/// The ABI version of the installed services library, as `(major, minor, patch)`. Needs the library to be loaded, which it is inside a
/// plugin that uses services.
pub fn installed_abi() -> (u32, u32, u32) {
    objects::installed_abi()
}

/// The names a plugin that uses services wants in scope: `use gnoblin::services::prelude::*;`.
///
/// It brings this crate under the name `gnoblin`, so `#[gnoblin::main]` and `gnoblin::Result` work with nothing else imported,
/// the classes of the core (`Gnoblin`, `Client`, ...), [`Result`](crate::Result) and [`ObjectsServicesExt`], whose `services()`
/// gives the handle a service is got from: `Power::get(&g.objects()?.services()?)?`. A service's classes are imported from its
/// module (`use gnoblin::services::power::Power;`).
pub mod prelude {
    pub use crate as gnoblin;
    pub use crate::core_api::*;
    #[cfg(feature = "program")]
    pub use crate::program;
    pub use crate::services::ObjectsServicesExt;
    pub use crate::{config, hooks, objects};
}
