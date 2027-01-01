//! `libgnoblin-std`: the optional desktop object model above the core.
//!
//! This crate is built as a `cdylib` whose SONAME is `libgnoblin-std.so.1` (set in `build.rs`; Cargo names the file
//! `libgnoblin_std_impl.so`, and dist installs it under the SONAME). It exports three symbols (`exports.rs`) and one versioned function
//! table (`table.rs`); everything a plugin does with it goes through the table. `gnoblin-std-abi` is the
//! contract, and the fixtures recorded from the removed TypeScript library (`tests/fixtures/reference`) hold what it does.
//!
//! What it holds, in the order a request meets it:
//!
//! - `providers`: what std registers with the core (the configuration observer; no window manager and no dialogs) and
//!   `gnoblin_std_init`, which does it.
//! - `table`: the C functions, each contained against a panic, each reading the caller's structs by their own `size`.
//! - `state`: the object model of one generation (clients, outputs, workspaces, desks, collections, listeners) and the one rule
//!   about callbacks: the library never runs a plugin callback inside a table call or while it holds a borrow of its state.
//! - `events`: `open`, and what the library hears from the core (a window appearing, going, changing; an output the same).
//! - `collection`: live collections and their selections (`where`), with tracked views that announce members that stop matching.
//! - `workspace`: workspaces and the membership of clients in them, dialogs, the keyboard when a window closes. A workspace keeps its
//!   fields private: its options are held to one set of rules whichever adapter they came through (`workspace::options`), and what
//!   the layout pass knows of it, and whether it is due a compute, is its own (`workspace::pass`).
//! - `attached`: a modal dialog and the window it blocks as one thing to move: the user's move of the dialog takes the window it is
//!   attached to along.
//! - `desks`: which output shows which workspace; the output policies (separate, duplicate, extend) and the workspace policy
//!   (manual, per output); showing a workspace, with a slide.
//! - `layout` and `floating`: the layout objects (the library's floating layout, and a layout the plugin implements through a C
//!   table) and the floating placement; `fit` refits windows to a new work area.
//! - `turn`: the pass that runs once after the listeners of a dispatch turn: it tells the listeners what changed, computes the dirty
//!   workspaces that are shown, writes their placements, and shows and hides windows.
//! - `animation`: the five easing curves, the transaction every transition goes through (begin, commit, abort and roll back, over
//!   a stage each generation owns), and the engine that sends the staged writes as timed writes joined to one `tween` node and
//!   follows the compositor's word on how each ended.
//! - `style`: scopes of style (every client, a workspace's, a selection's, one client's), the cascade, and what a resolved style
//!   becomes on a node: effects (shadows, borders, the backdrop blur), opacity and corner radius.
//! - `scene` and `camera`: nodes, views, `Camera3D` and the flat `Camera2D`, with the checks of the TypeScript scene.
//! - `policy` and `runtime`: the window policy (focus, the requests of windows, the keyboard move and resize, the drags and gestures
//!   that act on windows) and the runtime that hears the compositor's events for it and runs its timers. The library draws nothing.
//! - `time_format`: local time written the way a format says.
//! - `generation`: everything the library keeps for one generation, in one record per `GnoblinCtx` (the object model, the one object of
//!   each library id, the held clients, the runtime, the scene, the built-in layouts), its one shutdown hook and the one order in
//!   which a generation retires: through the hook when it is replaced or stopped (handing on to its successors), and through the guard
//!   the hook owns when it is abandoned and its hooks never run.
//!
//! The library reaches the compositor only through the installed core, as the plugin's guest: it holds the same handle on the
//! generation that the plugin does, made by `gnoblin_core::private::gnoblin_for`. It names the core SDK and the two ABI crates and
//! nothing of the core's implementation, so it runs on any ABI-compatible core. Nothing outside this crate's own tests may depend on
//! it as a Rust library (`impl-sealed`): a plugin that does carries a second copy of the object model, which is the failure
//! `cargo xtask dist-check` exists to catch.

mod animation;
mod attached;
mod augment;
mod bindings;
mod builtin;
mod builtin_api;
mod client_state;
mod collection;
mod desks;
mod display_api;
mod display_objects;
mod displays;
mod error;
mod events;
mod exports;
mod fit;
mod floating;
mod floating_api;
mod generation;
mod layout;
mod math;
mod nodes;
mod object;
mod objects;
mod plugin_state;
mod policy;
mod providers;
mod reservations;
mod runtime;
mod scene;
mod splits;
mod standalone;
mod state;
mod style;
mod table;
mod time_format;
mod turn;
mod workspace;
mod workspace_objects;

pub use exports::{
    gnoblin_std_abi_version, gnoblin_std_get_api, gnoblin_std_init, gnoblin_std_last_error, gnoblin_std_object_api,
};

/// What a test of the library may read and change (the notices it reported, the stock focus policy). Not part of the library's
/// interface: it is built for this crate's own tests, which enable the feature through a development dependency on the crate itself.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub use runtime::testing;

/// How many times this thread's library has asked the core for a node (a read or a write of one window, output or seat). A test that
/// says a turn does no work per window compares it before and after. Not part of the library's interface.
#[cfg(feature = "testing")]
#[doc(hidden)]
#[must_use]
pub fn native_accesses() -> u64 {
    nodes::accesses()
}

/// What this thread's library still keeps for the generation `ctx`, by the name of each part that keeps state per generation: a test
/// that ends a generation (replaced or abandoned) expects every count to be zero. Not part of the library's interface.
#[cfg(feature = "testing")]
#[doc(hidden)]
#[must_use]
pub fn kept_for(ctx: gnoblin_core_abi::GnoblinCtx) -> Vec<(&'static str, usize)> {
    generation::kept_for(ctx)
}
