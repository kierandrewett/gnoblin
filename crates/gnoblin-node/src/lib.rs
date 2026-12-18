//! The Node SDK for Gnoblin plugins: the Rust plugin SDK (`crates/gnoblin`) built as the Node-API addon of the package `gnoblin`, for
//! Node, Bun and Deno.
//!
//! The classes are generated from the catalogs at build time (`gnoblin-sdkgen`'s target `object-napi`) over the typed Rust API, so a
//! JavaScript or TypeScript plugin calls exactly what a Rust plugin calls. `crates/gnoblin-sdkgen/DESIGN.md` ("The Python and Node
//! classes") says what each kind of class becomes. This file holds the plugin's entry; [`glue`] holds what the generated classes are
//! written over.
//!
//! ```js
//! const gnoblin = require("gnoblin");
//!
//! gnoblin.exportFunction("osd::count", (g, args) => args.length);
//!
//! gnoblin.main((g) => {
//!   const workspace = new gnoblin.std.Workspace("main", { name: "Main" });
//!   g.log(`made ${workspace.name()}`);
//! });
//! ```
#![allow(unsafe_code)]

mod glue;

/// The classes of `gnoblin.model`, at the root of the package.
#[allow(clippy::all, dead_code, unused_imports, unused_mut, unused_variables)]
mod model {
    include!(concat!(env!("OUT_DIR"), "/rust-napi/model.rs"));
}

/// The classes of `gnoblin.std`, in the namespace `std`.
#[allow(clippy::all, dead_code, unused_imports, unused_mut, unused_variables)]
mod std_lib {
    include!(concat!(env!("OUT_DIR"), "/rust-napi/std.rs"));
}

/// The classes of `gnoblin.services`, in the namespace `services`.
#[allow(clippy::all, dead_code, unused_imports, unused_mut, unused_variables)]
mod services {
    include!(concat!(env!("OUT_DIR"), "/rust-napi/services.rs"));
}

use std::cell::RefCell;
use std::os::fd::BorrowedFd;
use std::sync::mpsc;

use napi::bindgen_prelude::{FnArgs, Function, FunctionRef};
use napi::threadsafe_function::ThreadsafeFunctionCallMode;
use napi::{Env, Status};
use napi_derive::napi;
use rustix::event::{PollFd, PollFlags, poll};

use glue::{Any, JsResult, err};

/// An export's function: the root, then the caller's arguments; what it returns is the answer.
type ExportFn = FunctionRef<FnArgs<(model::Gnoblin, Vec<Any>)>, Any>;

thread_local! {
    /// The exports registered before the plugin started, which `main` registers.
    static PENDING: RefCell<Vec<(String, ExportFn)>> = const { RefCell::new(Vec::new()) };
}

/// Registers `f` as the export `name` of the generation `g`.
fn register(g: &'static gnoblin::Gnoblin, name: &str, f: ExportFn) -> gnoblin::Result<()> {
    g.host()
        .export(name, move |args| {
            glue::call(
                &f,
                || {
                    Ok(FnArgs::from((
                        model::Gnoblin { inner: g.clone() },
                        args.iter().cloned().map(Any).collect(),
                    )))
                },
                |answer: Any| Ok(answer.0),
            )
        })
        .map(|_| ())
        .map_err(gnoblin::Fail::from)
}

/// Runs the plugin: connects to the session, calls `entry` with the root of the plugin's generation, and from then on runs every
/// callback the plugin gave on this thread, until the session stops the plugin. It returns at once; the process stays alive while the
/// plugin runs, and the plugin's own timers and promises run beside its callbacks on the same event loop.
///
/// The session takes the plugin as ready when `entry` returns: an `async` entry's code after its first `await` runs after that.
///
/// Outside a plugin (a script started by hand) it throws an error whose `code` is `unavailable`.
#[napi(ts_args_type = "entry: (g: Gnoblin) => void | Promise<void>")]
pub fn main(env: Env, entry: Function<'_, model::Gnoblin, ()>) -> napi::Result<()> {
    let _scope = glue::enter(&env);
    let entry = entry.create_ref()?;
    gnoblin_lang::start(move |g| {
        for (name, export) in PENDING.with_borrow_mut(std::mem::take) {
            register(g, &name, export)?;
        }
        glue::call(&entry, || Ok(model::Gnoblin { inner: g.clone() }), |()| Ok(()))
    })
    .map_err(err)?;
    let fd = gnoblin_lang::fd().ok_or_else(|| err(gnoblin_lang::not_running()))?;
    wake_for_turns(&env, fd)
}

/// Starts the thread that waits on the session's descriptor and wakes the JavaScript thread for a turn each time it is readable,
/// until a turn says the session stopped the plugin. The threadsafe function it holds keeps the process alive until then.
fn wake_for_turns(env: &Env, fd: BorrowedFd<'static>) -> JsResult<()> {
    let (ran, turned) = mpsc::channel::<bool>();
    let turn = env.create_function_from_closure::<(), (), _>("gnoblinTurn", move |call| {
        let _scope = glue::enter(call.env);
        let running = gnoblin_lang::turn().unwrap_or_else(|fail| {
            eprintln!("gnoblin: the plugin stops: {}", fail.full_text());
            false
        });
        let _ = ran.send(running);
        Ok(())
    })?;
    let wake = turn
        .build_threadsafe_function::<()>()
        .callee_handled::<false>()
        .build()?;
    std::thread::Builder::new()
        .name("gnoblin-wake".to_owned())
        .spawn(move || {
            loop {
                let mut fds = [PollFd::new(&fd, PollFlags::IN)];
                if poll(&mut fds, None).is_err() {
                    continue;
                }
                if wake.call((), ThreadsafeFunctionCallMode::NonBlocking) != Status::Ok {
                    break;
                }
                if !turned.recv().unwrap_or(false) {
                    break;
                }
            }
        })
        .map_err(|error| napi::Error::from_reason(format!("internal: cannot start the wake thread: {error}")))?;
    Ok(())
}

/// Registers `f` as the export `name`, which a `call` shortcut in `config.kdl` and `gnoblinctl plugin call NAME ARGS` run with the root
/// first and the caller's arguments; what `f` returns is the answer. Before the plugin starts, it is registered when `main` starts it.
/// Python's `gnoblin.export`: JavaScript reserves the word `export`, so no module can declare a function of that name.
#[napi(ts_args_type = "name: string, f: (g: Gnoblin, args: Array<unknown>) => unknown")]
pub fn export_function(name: String, f: ExportFn) -> napi::Result<()> {
    match gnoblin_lang::root() {
        Ok(g) => register(g, &name, f).map_err(err),
        Err(_) => {
            PENDING.with_borrow_mut(|pending| pending.push((name, f)));
            Ok(())
        }
    }
}

/// The root's own members.
mod root {
    use napi_derive::napi;

    use crate::model::Gnoblin;

    #[napi]
    impl Gnoblin {
        /// Writes an informational line to the session's log, tagged with the plugin.
        #[napi]
        pub fn log(&self, message: String) {
            self.inner.log(&message);
        }
    }
}
