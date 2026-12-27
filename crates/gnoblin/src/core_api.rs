//! The root items of the core API: what `gnoblin` has at its root besides `stdlib`, `services`, the modules and the attributes, and
//! what each prelude brings in. The crate root re-exports this module (`pub use core_api::*`), so the paths are `gnoblin::Fail`,
//! `gnoblin::Host`, `gnoblin::Client`.
//!
//! The core library's guests (`libgnoblin-std`, `libgnoblin-services`) compile the core API too, through the workspace crate
//! `gnoblin-core`, which shares these files and has the same root.

#[cfg(panic = "abort")]
compile_error!(
    "gnoblin plugins and the core need panic = \"unwind\", and this build uses panic = \"abort\". A panic in a callback is \
     caught at the ABI boundary and logged; with abort it would end the compositor. Remove `panic = \"abort\"` from the \
     [profile.*] section that builds this crate."
);

/// What a call of the SDK returns: a value, or the [`Fail`] that says why there is none. The failures of the core
/// ([`CoreError`]) and of the std library convert into it with `?`, so an entry function or a callback returns this.
pub type Result<T, E = Fail> = ::core::result::Result<T, E>;

pub use crate::callback::CallbackResult;
pub use crate::error::{CoreError, ErrorKind};
pub use crate::gnoblin::{CoreStats, Host, LogLevel, ModuleInfo, Poster, ScopedSubscription, Subscription};
pub use crate::object::typed::{Listener, Octets};
pub use crate::object::{ErrorCode, Fail, FailKind, Timing, Val};
pub use crate::objects::*;

/// Not public API: every item of the host layer under one path, for the core's guest libraries, which reach it through the
/// workspace crate `gnoblin-core`. A plugin names the root, [`tree`](crate::tree), [`input`](crate::input) and
/// [`process`](crate::process).
#[doc(hidden)]
pub mod host {
    pub use crate::callback::CallbackResult;
    pub use crate::error::{CoreError, ErrorKind, Result};
    pub use crate::events::{NodeEvent, WindowRequest};
    pub use crate::generated::*;
    pub use crate::gnoblin::{CoreStats, Host, LogLevel, ModuleInfo, Poster, ScopedSubscription, Subscription};
    pub use crate::input::{
        ChordEvent, ChordState, DragPhase, GestureEvent, GestureKind, GrabScope, PointerButton, PointerDrag, ScreenEdge,
    };
    pub use crate::owned::Value;
    pub use crate::process::{Command, Process, ProcessExit, Signal, Stream};
    pub use crate::stage::WriteStage;
    pub use crate::timed::{Effect, EffectKind, ProgramPass, Timing};
    pub use crate::tree::{Adoption, Answer, Client, Node, PendingCall, Pixels, Rect};
    pub use crate::value::{CatalogMember, Class, MemberKind, NodeId, PluginValue, SignalEvent};
}

/// The ABI major version this SDK was built for. A core of another major refuses to load the plugin.
pub const ABI_MAJOR: u32 = crate::abi::ABI_MAJOR;

/// The ABI minor version this SDK was built against. An older core runs the plugin; a function added in a later minor is
/// reported as unsupported by the wrapper that needs it.
pub const ABI_MINOR: u32 = crate::abi::ABI_MINOR;

/// The ABI version of the installed core, as `(major, minor, patch)`. Needs the core to be loaded, which it is inside a
/// plugin.
pub fn installed_abi() -> (u32, u32, u32) {
    crate::gnoblin::installed_abi_version()
}

/// A hash of the schema catalog the installed core was built with, for a quick check that generated constants match.
#[allow(unsafe_code)]
pub fn catalog_hash() -> u64 {
    // SAFETY: `gnoblin_catalog_hash` takes no arguments and only reads a constant.
    unsafe { crate::sys::gnoblin_catalog_hash() }
}

/// Not public API: what `#[gnoblin::main]` adds after the entry function. In a program plugin (feature `program`) it is the
/// program's `fn main`, which starts the plugin and serves it; in a native plugin it is nothing.
#[cfg(feature = "program")]
#[doc(hidden)]
#[macro_export]
macro_rules! __program_main {
    ($entry:ident) => {
        fn main() {
            ::std::process::exit($crate::program::run(|host| {
                let gnoblin = $crate::__private::root(host)?;
                $crate::__private::IntoInit::into_init($entry(gnoblin))
            }));
        }
    };
}

/// Not public API: what `#[gnoblin::main]` adds after the entry function. In a native plugin it is nothing.
#[cfg(not(feature = "program"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __program_main {
    ($entry:ident) => {};
}
