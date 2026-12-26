//! The typed object model of the core, `gnoblin.model`.
//!
//! The classes are rendered by `gnoblin-sdkgen` from the catalog (`crates/gnoblin-core-abi/schema`) into `generated/model_api.rs`
//! (`cargo xtask sdk-render`), over the client of the object protocol. [`Host::objects`] is the one way in: it asks the installed core for the table
//! that serves the namespace and gives the handle every class is made from. Nothing of the model is a function of the core's own
//! table, so a class added to the catalog is a class here with no change to this file.
#![allow(unsafe_code)]

use std::cell::Cell;

use crate::abi::{self as abi, GnoblinCtx, GnoblinObjectApi};
use crate::object::client::Api;

use crate::error::{CoreError, ErrorKind, Result};
use crate::gnoblin::Host;

/// The failure a closure of a typed class answers with (`Result<_, Fail>`). `?` on a call of the core converts into it.
pub use crate::object::Fail;

#[allow(dead_code, missing_docs, unused_variables, clippy::all)]
mod generated_api {
    include!("generated/model_api.rs");
}

pub use generated_api::*;

thread_local! {
    /// The handle `Host::objects` made last on this thread, with the generation it is for: a plugin opens the model once. The handle is
    /// leaked, like the host handle (`private::init`), so the slot has nothing to drop: a thread-local that needs dropping registers a
    /// destructor with the loader on first use, and the loader then refuses to unmap the plugin's library at `dlclose`, which is what
    /// the host's opt-in unload of a retired generation relies on.
    static OPENED: Cell<Option<(GnoblinCtx, &'static Objects)>> = const { Cell::new(None) };
    /// The root [`root_of`] made last on this thread, with the generation it is for. Leaked for the same reason as `OPENED`.
    static ROOT: Cell<Option<(GnoblinCtx, &'static Gnoblin)>> = const { Cell::new(None) };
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
pub fn for_generation(ctx: GnoblinCtx) -> crate::Result<Objects> {
    crate::private::gnoblin_for(ctx)
        .and_then(|g| g.objects())
        .map_err(Fail::from)
}

/// The root of the object model of the generation `ctx`: what every callback of the typed classes is handed first, so a callback reaches
/// the whole model without capturing a clone of the root. Asked again for the same generation, it gives the root it made before; the
/// root is made once per generation and leaked like the host handle, so the reference lives as long as the plugin runs. A generation that
/// has retired gets the error the retired generation gives, never the root of a newer one.
///
/// # Errors
///
/// The installed core is not usable by this SDK, or the generation has retired.
#[doc(hidden)]
pub fn root_of(ctx: GnoblinCtx) -> crate::Result<&'static Gnoblin> {
    if let Some((for_ctx, root)) = ROOT.get()
        && for_ctx == ctx
    {
        return Ok(root);
    }
    let root: &'static Gnoblin = Box::leak(Box::new(Gnoblin::get(&for_generation(ctx)?)?));
    ROOT.set(Some((ctx, root)));
    Ok(root)
}

/// What a plugin does with the root of the object model besides reading its classes: log, claim key chords, keep state across a reload
/// and reach the handle the classes are made from. They are the calls of the entry function's generation, which is the one running on
/// this thread.
///
/// [`keep_state`](Gnoblin::keep_state) and [`kept_state`](Gnoblin::kept_state) only forward to the host layer's calls of the same name,
/// and what they keep is the host's one store. They are here because hot reload is part of what the docs teach a plugin to do from the
/// root object (`docs/write-your-first-plugin.md`), and a plugin that keeps state need not reach for [`Gnoblin::host`].
impl Gnoblin {
    /// The handle of the generation that is running: the host layer under the root.
    fn running() -> &'static Host {
        crate::private::current_gnoblin().expect("the root `Gnoblin` is used inside a plugin's generation")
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

    /// Claims the key chord `chord` (`Super+Return` or `<Super>Return`) and calls `f` each time it is pressed, with the root of the
    /// generation the press is delivered to. The compositor withholds the chord from every client. `f` returns `()` or a `Result` (an
    /// `Err` is logged).
    ///
    /// ```no_run
    /// # fn plugin(g: &gnoblin::Gnoblin) -> gnoblin::Result<()> {
    /// g.bind("Super+q", |g| {
    ///     if let Some(client) = g.clients()?.focused()? {
    ///         client.close()?;
    ///     }
    ///     Ok::<(), gnoblin::Fail>(())
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The compositor refuses the chord, or the generation has retired.
    pub fn bind<F, R>(&self, chord: &str, mut f: F) -> Result<crate::host::Subscription>
    where
        F: FnMut(&Gnoblin) -> R + 'static,
        R: crate::host::CallbackResult,
    {
        let host = Self::running();
        let root = root_of(host.ctx())?;
        host.bind(chord, move |_| f(root))
    }

    /// Keeps `bytes` under `key` for the next generation of this plugin (a reload), with a `version` of the caller's choosing: a new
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

    /// Exports `export` (a function marked `#[gnoblin::export("name")]`) under its name, where a `call` shortcut in `config.kdl`
    /// and `gnoblinctl plugin call NAME [ARGS]` reach it. The function runs with the root of this generation and the caller's
    /// arguments; what it answers is what the caller reads. [`Host::export`] takes a closure instead.
    ///
    /// ```no_run
    /// # use gnoblin::{Export, Gnoblin, Val};
    /// fn show(g: &'static Gnoblin, args: &[Val]) -> gnoblin::Result<Val> {
    ///     let text = args.first().map(|arg| arg.text()).transpose()?.unwrap_or("");
    ///     g.log(&format!("osd: {text}"));
    ///     Ok(Val::Bool(true))
    /// }
    /// const SHOW: Export = Export::new("osd::show", show);
    ///
    /// # fn plugin(g: &Gnoblin) -> gnoblin::Result<()> {
    /// g.export(SHOW)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The installed core predates exports, or the generation has retired.
    pub fn export(&self, export: Export) -> Result<crate::host::Subscription> {
        let host = Self::running();
        let root = root_of(host.ctx())?;
        let run = export.run;
        host.export(export.name, move |args| run(root, args))
    }

    /// This plugin's own block of `config.kdl`: the keys of its section that are not the host's, as the user wrote them, each with
    /// its place. See [`crate::config`].
    ///
    /// # Errors
    ///
    /// The installed core predates plugin blocks, or the generation has retired.
    pub fn config(&self) -> Result<crate::config::Block> {
        Self::running().config()
    }

    /// Runs `f` with the root of this generation and the new block each time an edit of `config.kdl` changes this plugin's keys.
    /// A plugin with no such callback is reloaded instead, so its entry function reads the new block.
    ///
    /// # Errors
    ///
    /// The installed core predates plugin blocks, or the generation has retired.
    pub fn on_config<F>(&self, mut f: F) -> Result<crate::host::Subscription>
    where
        F: FnMut(&Gnoblin, &crate::config::Block) + 'static,
    {
        let host = Self::running();
        let root = root_of(host.ctx())?;
        host.on_config(move |_, block| f(root, block))
    }

    /// Logs `problem` (a wrong setting of this plugin's block) as a warning: `FILE:LINE: message`.
    pub fn report_config(&self, problem: &crate::config::Problem) {
        Self::running().report_config(problem);
    }

    /// Calls the export that holds `name` (another plugin's [`Export`]) with `args`, now, and returns its answer in words.
    ///
    /// # Errors
    ///
    /// No plugin exports `name`, the export failed, or the generation has retired.
    pub fn call_export(&self, name: &str, args: &[crate::object::Val]) -> Result<String> {
        Self::running().call_export(name, args)
    }

    /// Emits the plugin event `name` with `args` (booleans, integers, doubles and text) and returns at once. Every
    /// [`on_event`](Gnoblin::on_event) of `name` of every running plugin, this one included, hears it later, in the order the
    /// events were emitted. An event nobody listens to is dropped. Unlike an export, an event has any number of listeners and
    /// no answer. `area::what` (`osd::shown`) is the convention.
    ///
    /// # Errors
    ///
    /// `name` is empty, an argument is of another kind, the installed core predates events, or the generation has retired.
    pub fn emit_event(&self, name: &str, args: &[crate::object::Val]) -> Result<()> {
        Self::running().emit_event(name, args)
    }

    /// Runs `f` with the root of this generation and the arguments of every plugin event `name` that any plugin emits
    /// ([`emit_event`](Gnoblin::emit_event)), this one included, between callbacks. An `Err` from `f` is logged with this
    /// plugin named. The listener ends with the generation: a plugin that reloads hears nothing more in its old generation.
    ///
    /// # Errors
    ///
    /// `name` is empty, the installed core predates events, or the generation has retired.
    pub fn on_event<F>(&self, name: &str, mut f: F) -> Result<crate::host::Subscription>
    where
        F: FnMut(&Gnoblin, &[crate::object::Val]) -> crate::Result<()> + 'static,
    {
        let host = Self::running();
        let root = root_of(host.ctx())?;
        host.on_event(name, move |args| f(root, args))
    }

    /// The [`Host`] of the running generation: the layer under the classes, with the node tree ([`crate::tree`]), the input claims
    /// the classes do not make ([`crate::input`]), programs ([`crate::process`]), timers and the [`hooks`](crate::hooks).
    ///
    /// ```no_run
    /// # fn plugin(g: &gnoblin::Gnoblin) -> gnoblin::Result<()> {
    /// g.host().after(500, |host| host.log("half a second later"))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn host(&self) -> &'static Host {
        Self::running()
    }
}

/// A function a plugin exports by name: what `#[gnoblin::export("name")]` makes of the function it marks, and what
/// [`Gnoblin::export`] registers. Nothing is exported until the plugin registers it, so a plugin chooses when, and whether.
#[derive(Clone, Copy, Debug)]
pub struct Export {
    name: &'static str,
    run: fn(&'static Gnoblin, &[crate::object::Val]) -> crate::Result<crate::object::Val>,
}

impl Export {
    /// The function `run`, to be exported as `name` (`area::verb`, such as `osd::show`, is the convention).
    pub const fn new(
        name: &'static str,
        run: fn(&'static Gnoblin, &[crate::object::Val]) -> crate::Result<crate::object::Val>,
    ) -> Export {
        Export { name, run }
    }

    /// The name it is exported as.
    pub const fn name(&self) -> &'static str {
        self.name
    }
}
