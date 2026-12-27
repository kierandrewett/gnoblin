//! The object protocol of Gnoblin's libraries, written once.
//!
//! `libgnoblin-core` and `libgnoblin-std` serve classes, properties, methods and signals from a catalog through one small table
//! (`GnoblinObjectApi`, in `gnoblin-core-abi`), so a class added to the catalog is a catalog file and a Rust implementation and no
//! new function in a table. This crate is both ends of that table:
//!
//! - [`Val`] is the value that crosses, and [`wire`] converts it to and from the ABI's `GnoblinValue`;
//! - [`server`] gives a library its classes: a [`server::Builder`] to implement them, the object table of a generation, argument
//!   checks, references, listeners and the turn that tells them, and the `extern "C"` functions of the table;
//! - [`client`] is how the SDK calls a table: [`client::Api`] for the calls and [`client::Object`] for a reference that
//!   releases itself;
//! - [`catalog`] is the static form of a namespace's schema files that a library is built from (`gnoblin-sdkgen` writes it);
//! - [`Fail`] is a failed call as data (its [`FailKind`], code, reason, site and words), and [`site`] builds and compares the site
//!   `Class#id.member` it names.
//!
//! The client half (everything but [`server`] and [`catalog`]) is compiled into every plugin as part of the published `gnoblin` crate,
//! so its files are in `crates/gnoblin/src/__private/object`, and this crate (`publish = false`) compiles the same files beside the
//! server for the libraries. The files name this crate `crate::object` and the ABI `crate::abi`.
//!
//! `crates/gnoblin-core-abi/DESIGN.md` states what may change.

/// What the shared source calls this crate and the ABI.
use crate as object;
use gnoblin_core_abi as abi;

pub mod catalog;
#[path = "../../gnoblin/src/__private/object/client.rs"]
pub mod client;
#[path = "../../gnoblin/src/__private/object/error.rs"]
mod error;
pub mod server;
#[path = "../../gnoblin/src/__private/object/site.rs"]
pub mod site;
#[path = "../../gnoblin/src/__private/object/typed.rs"]
pub mod typed;
#[path = "../../gnoblin/src/__private/object/value.rs"]
mod value;
#[path = "../../gnoblin/src/__private/object/wire.rs"]
pub mod wire;

pub use error::{ErrorCode, Fail, FailKind, Res};
pub use value::{Callable, ClassId, Closure, MemberId, Obj, Timing, Val};
