//! `libgnoblin-services`: the optional library of desktop services a shell reads, beside std.
//!
//! This crate is built as a `cdylib` whose SONAME is `libgnoblin-services.so.1` (set in `build.rs`; Cargo names the file
//! `libgnoblin_services_impl.so`, and dist installs it under the SONAME). It exports three symbols (`exports.rs`) and one versioned
//! function table (`table.rs`) whose one function past the header hands out the object protocol of `gnoblin.services`: every service is
//! a class of that catalog (`crates/gnoblin-services-abi/schema`), and the language SDKs reach it through the classes the generator
//! writes. `gnoblin-services-abi` is the contract.
//!
//! What it holds:
//!
//! - `object`: the classes of the catalog, served by `gnoblin-object`, and how the library ties them to the core: a generation is
//!   attached the first time it makes an object, and its objects go when its shutdown hook runs or when it is thrown away unserved.
//!   Nothing is registered with the core, so a shell that reads the battery changes no policy of the desktop, and a core-only shell can
//!   use it without std.
//! - `backend`: what a service's client shares with the generations that read it. A client runs at process scope, on a thread of the
//!   library's own, and folds what it hears into one reading; each generation that reads the service is posted one turn when the
//!   reading changed, however many changes arrived, and tells its listeners from it. A reload therefore keeps the client and its
//!   connection: the new generation reads the reading the client already has.
//! - `power`: the battery, from UPower's display device on the system bus (`power/upower.rs`, with the feature `dbus`).
//!
//! The library reaches the compositor only through the installed core, as the shell's guest: it holds the same handle on the generation
//! that the shell does (`gnoblin_core::private::gnoblin_for`). It names nothing of std. Nothing outside this crate's own tests may depend
//! on it as a Rust library (`impl-sealed`).

mod backend;
mod error;
mod exports;
mod object;
mod power;
mod table;

pub use exports::{gnoblin_services_abi_version, gnoblin_services_get_api, gnoblin_services_last_error};
