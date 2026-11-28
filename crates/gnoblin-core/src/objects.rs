//! The typed object model of the core, `gnoblin.model`.
//!
//! The classes are written by `gnoblin-sdkgen` from the catalog (`crates/gnoblin-core-abi/schema`) into `OUT_DIR` at build time, over the
//! client of the object protocol (`gnoblin-object`). [`Host::objects`] is the one way in: it asks the installed core for the table
//! that serves the namespace and gives the handle every class is made from. Nothing of the model is a function of the core's own
//! table, so a class added to the catalog is a class here with no change to this file.
#![allow(unsafe_code)]

use std::cell::Cell;

use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinObjectApi};
use gnoblin_object::client::Api;

use crate::error::{CoreError, ErrorKind, Result};
use crate::gnoblin::Host;

/// The failure a closure of a typed class answers with (`Result<_, Fail>`). `?` on a call of the core converts into it.
pub use gnoblin_object::Fail;

#[allow(dead_code, missing_docs, unused_variables, clippy::all)]
mod generated_api {
    include!(concat!(env!("OUT_DIR"), "/rust-objects/model_api.rs"));
}

pub use generated_api::*;

thread_local! {
    /// The handle `Host::objects` made last on this thread, with the generation it is for: a shell opens the model once. The handle is
    /// leaked, like the host handle (`private::init`), so the slot has nothing to drop: a thread-local that needs dropping registers a
    /// destructor with the loader on first use, and the loader then refuses to unmap the shell's library at `dlclose`, which is what
    /// the host's opt-in unload of a retired generation relies on.
    static OPENED: Cell<Option<(GnoblinCtx, &'static Objects)>> = const { Cell::new(None) };
}

impl From<Fail> for CoreError {
    fn from(fail: Fail) -> CoreError {
        CoreError::new(ErrorKind::from_code(fail.code), fail.message)
    }
}

/// What a handler of a typed class answers the core's errors as: `?` on a call of the core (`g.objects()?`) inside a closure that
/// returns `Result<_, Fail>` ends the handler with the core's failure, its kind as the code and its text as the message.
impl From<CoreError> for Fail {
    fn from(error: CoreError) -> Fail {
        Fail::new(error.kind().code(), error.to_string())
    }
}

impl Host {
    /// The typed object model of `gnoblin.model` for this generation. Asked again, it gives the handle it made before, so the ids of
    /// the classes are looked up once.
    ///
    /// # Errors
    ///
    /// The installed core does not serve the namespace.
    pub fn objects(&self) -> Result<Objects> {
        let ctx = self.ctx();
        if let Some((for_ctx, objects)) = OPENED.get()
            && for_ctx == ctx
        {
            return Ok(objects.clone());
        }
        let mut raw: *const GnoblinObjectApi = core::ptr::null();
        // SAFETY: `raw` is a live local the core writes, and the name is borrowed for the call.
        let code = unsafe { (self.api().object_api)(ctx, abi::GnoblinStr::borrowed("gnoblin.model"), &raw mut raw) };
        crate::error::check(code)?;
        // SAFETY: the table the core returns is static.
        let raw =
            unsafe { raw.as_ref() }.ok_or_else(|| CoreError::new(ErrorKind::Abi, "the core gave no object table"))?;
        let objects = Objects::new(Api::new(raw, ctx, crate::private::last_error));
        OPENED.set(Some((ctx, Box::leak(Box::new(objects.clone())))));
        Ok(objects)
    }
}

/// The typed model of the generation `ctx`: what another library's typed API reads a `Client` (or any class of the model) it hands out
/// with, since that value names the core's table and not its own. It is [`Host::objects`] of that generation.
///
/// # Errors
///
/// The installed core is not usable by this SDK, or the generation has retired.
#[doc(hidden)]
pub fn for_generation(ctx: GnoblinCtx) -> gnoblin_object::Res<Objects> {
    crate::private::gnoblin_for(ctx)
        .and_then(|g| g.objects())
        .map_err(Fail::from)
}

/// What a shell does with the root of the object model besides reading its classes: log, claim key chords, keep state across a reload
/// and reach the handle the classes are made from. They are the calls of the entry function's generation, which is the one running on
/// this thread.
///
/// [`keep_state`](Gnoblin::keep_state) and [`kept_state`](Gnoblin::kept_state) only forward to the host layer's calls of the same name,
/// and what they keep is the host's one store. They are here because hot reload is part of what the docs teach a shell to do from the
/// root object (`docs/write-your-first-shell.md`), and a shell that keeps state need not reach for [`Gnoblin::host`].
impl Gnoblin {
    /// The handle of the generation that is running: the host layer under the root.
    fn running() -> &'static Host {
        crate::private::current_gnoblin().expect("the root `Gnoblin` is used inside a shell's generation")
    }

    /// Writes an informational line to the core's log, tagged with this generation.
    pub fn log(&self, message: &str) {
        Self::running().log(message);
    }

    /// Writes a line at `level` to the core's log.
    pub fn log_at(&self, level: crate::host::LogLevel, message: &str) {
        Self::running().log_at(level, message);
    }

    /// The handle every class is made from: `Workspace::new(&gnoblin.objects()?, "main")`. Asked again, it gives the handle it made
    /// before.
    ///
    /// # Errors
    ///
    /// The installed core does not serve the namespace.
    pub fn objects(&self) -> Result<Objects> {
        Self::running().objects()
    }

    /// Claims the key chord `chord` (`Super+Return` or `<Super>Return`) and calls `f` each time it is pressed. The compositor withholds
    /// the chord from every client. `f` returns `()` or a `Result` (an `Err` is logged).
    ///
    /// # Errors
    ///
    /// The compositor refuses the chord.
    pub fn bind<F, R>(&self, chord: &str, f: F) -> Result<crate::host::Subscription>
    where
        F: FnMut() -> R + 'static,
        R: crate::host::CallbackResult,
    {
        Self::running().bind(chord, f)
    }

    /// Keeps `bytes` under `key` for the next generation of this shell (a reload), with a `version` of the caller's choosing: a new
    /// generation that finds a version it does not understand starts from nothing. The store is dropped when the compositor restarts
    /// and holds at most 16 MiB.
    ///
    /// # Errors
    ///
    /// The store is full, or the generation has retired.
    pub fn keep_state(&self, key: &str, bytes: &[u8], version: u32) -> Result<()> {
        Self::running().keep_state(key, bytes, version)
    }

    /// What an earlier generation kept under `key`, with the version it kept it at; `None` when nothing is kept.
    ///
    /// # Errors
    ///
    /// The generation has retired.
    pub fn kept_state(&self, key: &str) -> Result<Option<(Vec<u8>, u32)>> {
        Self::running().kept_state(key)
    }

    /// The host layer of the running generation, for the language runtimes and the libraries built on this crate.
    #[doc(hidden)]
    pub fn host(&self) -> &'static Host {
        Self::running()
    }
}
