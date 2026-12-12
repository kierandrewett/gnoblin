//! The plugin host.
//!
//! A plugin is a generation: one load of one native module. The host owns its life:
//!
//! - [`generation`]: generation contexts, the registrations each one owns (callbacks, listeners, shutdown hooks, posted
//!   work), the event queue and the dispatch loop. A retiring generation's registrations are removed with it, each release
//!   runs exactly once, and every later call it makes is refused.
//! - [`native`] and [`retire`]: the loader of `.so` plugins (unique copy, `dlopen`, entry check, `init`), and the bounded,
//!   visible list of the libraries it cannot unmap. One loader: the core library instantiates it over its function table.
//! - [`lifecycle`]: one owner for a generation's lifetime ([`lifecycle::Lifecycle`]: start, stage, commit, abandon, stop) and
//!   the one commit order: every refusal (the load, `init`, the init budget) before the old generation's first shutdown hook,
//!   then the old generation's end, the new one's takeover and the old one's retirement. A staged generation is a move-only
//!   [`lifecycle::Staged`] token that abandons its generation when dropped unconsumed.
//! - [`reload`]: the native plugin over the lifecycle ([`reload::NativePlugin`]: a module path, its lifecycle and a controller),
//!   the [`reload::ReloadController`] the compositor edge, `gnoblinctl` and the watcher call, the build step and the module
//!   watch of the developer loop.
//! - [`supervisor`]: the strike policy that decides between restaging a faulted generation and giving up.
//! - [`watch`]: the debounced file watcher, with a caller-supplied test of which files matter.
//! - [`process`]: the programs a plugin starts, owned by generation, held while their generation is staged (keyed by the
//!   generation, not the thread), adopted across a reload, ended with a report.
//! - [`std_library`]: where `libgnoblin-std.so.1` is, and whether a plugin links it, so the loader opens std beside the core before a
//!   std plugin under a prefix the loader's own path does not reach.
//! - [`dirwatch`]: the process's one inotify instance and its one thread, `gnoblin-watch`, that every file watcher is a table entry on.
//! - [`guard`] and [`handle`]: panic containment with the per-thread last-error text, and handle encoding.
//!
//! Nothing here names the compositor's tree. `gnoblin-core-impl` consumes the generations, the loader, the lifecycle (through
//! [`reload::NativePlugin`]), the supervisor, the process table and the guard.

gnoblin_log::logger!(pub(crate) log = "plugin-host");

pub mod dirwatch;
pub mod generation;
pub mod guard;
pub mod handle;
pub mod lifecycle;
pub mod native;
pub mod process;
pub mod reload;
pub mod retire;
pub mod std_library;
pub mod supervisor;
pub mod watch;
