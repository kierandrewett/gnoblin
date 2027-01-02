//! `libgnoblin-core`: the implementation of the plugin ABI.
//!
//! This crate is built as a `cdylib` whose SONAME is `libgnoblin-core.so.1` (set in `build.rs`; Cargo names the file
//! `libgnoblin_core_impl.so`, and dist installs it under the SONAME). It exports four symbols (`exports.rs`) and one
//! versioned function table (`table.rs`); everything a plugin does goes through the table.
//!
//! What it holds:
//!
//! - `registry`: the C handles over `gnoblin-plugin-host`'s generations, registrations, event queue and dispatch loop, which
//!   keep their invariants (`E_RETIRED` after retirement, `drop_user`
//!   exactly once, staged registrations inactive, `E_THREAD` off the plugin thread).
//! - panic containment for every exported function and every call into plugin code, and the loader (unique-copy `dlopen`,
//!   the entry check, `init`, and the bounded retire list): both are `gnoblin-plugin-host`'s, used through `host`.
//! - `catalog`: the schema catalog, generated at build time, behind the `catalog_*` functions.
//! - `memory`: owned buffers lent to a plugin and taken back.
//! - `session`: what belongs to the plugin instance on its plugin thread and outlives a generation: the tree session (link, mirror,
//!   per-tick transaction builder and gate, `gnoblin-tree-client`), the programs the plugin started, the input claims it holds, its
//!   timers and the state it keeps across reloads. `tree`, `listen` and `procs` are the ABI functions over it.
//! - `document`: the plugin host's commit of the settings a plugin without a runtime of its own wrote to the devices and to the
//!   compositor (`gnoblin.input.document`), over the document the compositor holds.
//! - `values`: values across the boundary and their conversion to and from the tree's.
//! - `host`: the Rust interface the compositor edge and the tests use.
//!
//! The compositor is not linked here yet: no Wayland, no `gnoblin_main`. The host gives the plugin thread a
//! [`host::TreeLinkProvider`] (what `tree_attach` opens: a socket, the in-process queue, or the fake compositor of the tests), and
//! signals reach the plugin through [`host::publish`], which is also what the compositor edge will call. Nothing outside this crate's own tests and its
//! `rlib_control` example may depend on it as a Rust library (`impl-sealed`): a plugin that does carries a second copy of
//! the core, which is the failure `cargo xtask dist-check` exists to catch.

gnoblin_log::logger!(pub(crate) log = "core");

// Panic containment and the last-error text live in the plugin host, which the loader needs as well; the core's own
// modules reach them as `crate::guard`.
use gnoblin_plugin_host::guard;

mod bridge;
pub mod budget;
mod catalog;
mod check_role;
pub mod document;
mod events;
mod exports;
mod figures;
mod heap;
pub mod hooks;
pub mod host;
mod listen;
mod memory;
mod model;
mod native_plugin;
mod notices;
mod object;
mod plugin_config;
mod plugin_events;
mod plugin_exports;
mod procs;
pub mod providers;
mod registry;
mod role;
mod session;
pub mod slots;
mod stage;
pub mod std_host;
mod table;
mod tree;
mod values;
pub mod verbs;
mod verbs_abi;
mod wake;

#[cfg(feature = "test-driver")]
mod driver;

#[cfg(feature = "test-driver")]
mod driver_anim;

#[cfg(feature = "test-driver")]
mod driver_examples;

#[cfg(feature = "test-driver")]
mod driver_reload;

#[cfg(feature = "test-driver")]
mod driver_script;

pub use exports::{gnoblin_abi_version, gnoblin_catalog_hash, gnoblin_get_api, gnoblin_last_error, gnoblin_main};

#[cfg(feature = "test-driver")]
pub use driver::gnoblin_test_main;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod loop_tests;

#[cfg(test)]
mod idle_tests;

#[cfg(test)]
mod tree_tests;
