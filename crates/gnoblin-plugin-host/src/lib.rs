//! The language-neutral shell host.
//!
//! A shell is a generation: one load of one module, in whatever language. The host owns what is the same for every
//! language, and the language libraries own what is not:
//!
//! - [`generation`]: generation contexts, the registrations each one owns (callbacks, listeners, shutdown hooks, posted
//!   work), the event queue and the dispatch loop. A retiring generation's registrations are removed with it, each release
//!   runs exactly once, and every later call it makes is refused.
//! - [`native`] and [`retire`]: the loader of `.so` shells (unique copy, `dlopen`, entry check, `init`), and the bounded,
//!   visible list of the libraries it cannot unmap. One loader: the core library instantiates it over its function table.
//! - [`runtime`]: language dispatch: what a path is (a native shell, or a script and the runtime library that runs it by its
//!   extension) and the runtime libraries the loader keeps open (`gnoruntime_entry_v1`).
//! - [`lifecycle`]: one owner for a generation's lifetime ([`lifecycle::Lifecycle`]: start, stage, commit, abandon, stop) and
//!   the one commit order: every refusal (the load, `init`, the init budget, the runtime's `activate`) before the old
//!   generation's first shutdown hook, the runtime's `activate` as the point of no return, then the old generation's end, the
//!   new one's takeover and the old one's retirement. A staged generation is a move-only [`lifecycle::Staged`] token that
//!   abandons its generation when dropped unconsumed.
//! - [`stage`]: the JavaScript engine's own stage, commit, abandon and swap protocol, with rollback marks and failure recovery
//!   that keeps the old generation. A language plugs its own stage and swap steps in through two traits.
//! - [`reload`]: the native shell over the lifecycle ([`reload::NativeShell`]: a module path, its lifecycle and a controller),
//!   the [`reload::ReloadController`] the compositor edge, `gnoblinctl` and the watcher call, the build step and the module
//!   watch of the developer loop.
//! - [`supervisor`]: the strike policy that decides between restaging a faulted generation and giving up.
//! - [`watch`]: the debounced file watcher, with a caller-supplied test of which files matter.
//! - [`process`]: the programs a shell starts, owned by generation, held while their generation is staged (keyed by the
//!   generation, not the thread), adopted across a reload, ended with a report.
//! - [`std_library`]: where `libgnoblin-std.so.1` is, and whether a shell links it, so the loader opens std beside the core before a
//!   std shell under a prefix the loader's own path does not reach.
//! - [`guard`] and [`handle`]: panic containment with the per-thread last-error text, and handle encoding.
//!
//! Nothing here names QuickJS, Python or the compositor's tree. `gnoblin-js` consumes the supervisor, the watcher, the
//! process table and the stage protocol; `gnoblin-core-impl` consumes the generations, the loader, the lifecycle (through
//! [`reload::NativeShell`]) and the guard.

gnoblin_log::logger!(pub(crate) log = "plugin-host");

pub mod generation;
pub mod guard;
pub mod handle;
pub mod lifecycle;
pub mod native;
pub mod process;
pub mod reload;
pub mod retire;
pub mod runtime;
pub mod stage;
pub mod std_library;
pub mod supervisor;
pub mod watch;
