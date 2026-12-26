//! The client half of the object protocol: [`Val`], the value that crosses, its conversion to and from the ABI's `GnoblinValue`
//! ([`wire`]), the calls through a library's object table ([`client`]) and the typed classes' shared part ([`typed`]). `gnoblin-object`
//! compiles the same files beside the server half that the libraries use.

pub mod client;
mod error;
pub mod site;
pub mod typed;
mod value;
pub mod wire;

pub use error::{ErrorCode, Fail, FailKind, Res};
pub use value::{Callable, ClassId, Closure, MemberId, Obj, Timing, Val};
