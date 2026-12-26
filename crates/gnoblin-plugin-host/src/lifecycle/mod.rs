//! One owner for a plugin's chain of generations on the core side: start, stage, commit, abandon and stop, in one order.
//!
//! [`Lifecycle`] holds the generation of one plugin that serves and the ones that retired, and is the only code that moves a
//! generation of that plugin from one phase to the next. A host keeps one lifecycle per plugin; they share the loader and the
//! generation host, and nothing one of them does touches another plugin's generations. Its participants hear each phase through the host's
//! [`LifecycleObserver`](crate::generation::LifecycleObserver) (the core's session, its object library, the callback budget)
//! and through the module's entry (`init`, `shutdown`).
//!
//! **Stage.** [`Lifecycle::stage`] loads the module into a new generation and runs its `init` while the old one serves. Its
//! registrations receive nothing (a replaying listener has the events it matches held, to hear them once the generation
//! activates: [`crate::generation`]), its claims and programs wait, what it writes is held in a rollback mark. The result
//! is a [`Staged`] token: [`Lifecycle::commit`] or [`Lifecycle::abandon`] consumes it, and a token that is dropped
//! unconsumed abandons its generation, so a stage cannot leak.
//!
//! **Commit.** The order lives in [`Lifecycle::commit`] and nowhere else:
//!
//! 1. `vet(new)`: the host may refuse a generation whose `init` held the host thread past the init budget. A refusal abandons
//!    `new`; the old generation is untouched. This is the last refusal: past it is the **point of no return**.
//! 2. The old generation ends: observers hear `ending(old, Some(new))`, its shutdown hooks run, then its entry's `shutdown`.
//! 3. The new generation takes over (`activated`): the old claims are released and the new ones sent behind them in one
//!    transaction, the programs it asked for start, and its registrations receive events from now.
//! 4. The old generation retires: its registrations go and each release runs once, observers hear `retired(old, Active)`, and
//!    its library joins the retire list without being unmapped.
//!
//! Every refusal (the load, `init`, `vet`) comes before the first shutdown hook. Every generation, an abandoned one included,
//! ends `Retired`: an abandoned one is heard as `retired(id, Staged)` and never as `ending`.
//!
//! The tests are in `tests.rs`.

use std::path::Path;

use crate::generation::{GenerationId, GenerationState, PluginRef};
use crate::log;
use crate::native::{Copying, LoadError, NativeLoader, NativeModule};
use crate::reload::{ReloadError, ReloadFailure, Reloaded};

/// A generation that is staged and waits for [`Lifecycle::commit`] or [`Lifecycle::abandon`]. A token is consumed once; one
/// that is dropped instead abandons its generation: what its `init` registered is removed without a callback and what it
/// wrote is rolled back.
#[must_use = "a staged generation that is dropped is abandoned"]
pub struct Staged<E: 'static> {
    /// `None` only once the token was consumed.
    module: Option<NativeModule<E>>,
}

impl<E: 'static> Staged<E> {
    /// The staged generation.
    pub fn generation(&self) -> GenerationId {
        self.module().generation()
    }

    /// The staged generation's module.
    pub fn module(&self) -> &NativeModule<E> {
        self.module
            .as_ref()
            .expect("a staged token holds its generation until it is consumed")
    }

    fn into_module(mut self) -> NativeModule<E> {
        self.module
            .take()
            .expect("a staged token holds its generation until it is consumed")
    }
}

impl<E: 'static> Drop for Staged<E> {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            log::warn!(
                "generation {} was staged and never committed: abandoned",
                module.generation()
            );
            module.abandon();
        }
    }
}

/// The generations of one plugin on its host thread: the one that serves, and the ones that retired.
///
/// Not `Send`: it lives on the thread that loaded the plugin, which is the host thread, and every method runs there.
pub struct Lifecycle<E: 'static> {
    loader: &'static NativeLoader<E>,
    plugin: PluginRef,
    current: Option<NativeModule<E>>,
    /// The generations that retired, oldest first. Their libraries are mapped for good, so keeping the handles costs nothing,
    /// and a test or `gnoblinctl plugin list` can read each one's last counters.
    retired: Vec<NativeModule<E>>,
    /// Reloads that committed: the next staged generation's `reload_count` is this plus one.
    committed: u32,
}

impl<E: 'static> Lifecycle<E> {
    /// A lifecycle of `plugin`, whose generations `loader` loads. Nothing serves until [`start`](Self::start).
    pub fn new(loader: &'static NativeLoader<E>, plugin: PluginRef) -> Self {
        Self {
            loader,
            plugin,
            current: None,
            retired: Vec::new(),
            committed: 0,
        }
    }

    /// The plugin whose generations these are.
    pub fn plugin(&self) -> &PluginRef {
        &self.plugin
    }

    /// The loader the generations come from.
    pub fn loader(&self) -> &'static NativeLoader<E> {
        self.loader
    }

    /// The generation that serves, if the plugin has started and not stopped.
    pub fn current(&self) -> Option<&NativeModule<E>> {
        self.current.as_ref()
    }

    /// The generations that retired, oldest first. Each is refused every call (`E_RETIRED`); its counters are readable.
    pub fn retired(&self) -> &[NativeModule<E>] {
        &self.retired
    }

    /// Loads the plugin for the first time: stage, `init` (a native `init` timed as every native `init` is), and the takeover
    /// of steps 2 and 4. The first generation has no predecessor to keep serving, so it is not vetted: an `init` past the
    /// budget only counts a strike. A plugin that serves already stays as it is.
    ///
    /// # Errors
    ///
    /// [`LoadError`]: nothing was loaded and nothing is left behind.
    pub fn start(&mut self, path: &Path) -> Result<GenerationId, LoadError> {
        if let Some(current) = &self.current {
            return Ok(current.generation());
        }
        let module = self
            .loader
            .load(&self.plugin, path, Copying::Unique, 0)
            .inspect_err(|error| {
                log::error!(
                    "{}: the plugin {} did not start: {error}",
                    path.display(),
                    self.plugin.name
                );
            })?;
        if let Err(message) = module.activate() {
            module.abandon();
            let error = LoadError::Init {
                path: path.to_owned(),
                code: gnoblin_core_abi::E_ERR,
                message: format!("the staged generation could not take over: {message}"),
            };
            log::error!(
                "{}: the plugin {} did not start: {error}",
                path.display(),
                self.plugin.name
            );
            return Err(error);
        }
        let generation = module.generation();
        log::info!(
            generation = generation,
            "{}: generation {generation} of the plugin {} ({}) is running",
            path.display(),
            self.plugin.name,
            module.label()
        );
        self.current = Some(module);
        Ok(generation)
    }

    /// Stages a fresh load of `path` beside the generation that serves: the file is copied to a private path and opened, and the
    /// new generation's `init` runs. Past the retire limit the load is refused before the library is copied.
    ///
    /// # Errors
    ///
    /// [`LoadError`]: nothing is left behind, and the generation that serves is untouched.
    pub fn stage(&mut self, path: &Path) -> Result<Staged<E>, LoadError> {
        let module = self
            .loader
            .load(&self.plugin, path, Copying::Unique, self.committed + 1)?;
        Ok(Staged { module: Some(module) })
    }

    /// Makes the staged generation the one that serves, in the order of the module docs.
    ///
    /// # Errors
    ///
    /// [`ReloadFailure`]: the staged generation was refused before the point of no return and is abandoned; the generation that
    /// served (if any) still serves, untouched. Its text is logged.
    pub fn commit(&mut self, staged: Staged<E>) -> Result<Reloaded, ReloadFailure> {
        let new = staged.into_module();
        let running = self.current.as_ref().map(NativeModule::generation);
        if new.state() != GenerationState::Staged {
            let state = new.state();
            return Err(self.refuse(new, |id| format!("generation {id} is {state:?}, not staged")));
        }
        // 1. A generation whose `init` misbehaved (it held the host thread past its budget) does not replace the last good one.
        // Past this check is the point of no return.
        if running.is_some()
            && let Err(reason) = self.loader.host().vet(new.generation())
        {
            return Err(self.refuse(new, |id| format!("generation {id} {reason}")));
        }
        // 2. The old generation finishes: its hooks may write what its successor reads, and it must not be called again once the
        // new one has its chords.
        if let Some(old) = &self.current {
            old.end_for(Some(new.generation()));
        }
        // 3. The takeover. The generation was checked staged above, on this thread, so a refusal is a host bug; the old
        // generation, ended, is kept as the one that serves.
        if let Err(message) = self.loader.host().activate(new.generation()) {
            return Err(self.refuse(new, |_| message));
        }
        // 4. The old generation retires.
        let (previous, removed) = match self.current.take() {
            Some(old) => {
                let removed = old.retire();
                let id = old.generation();
                self.retired.push(old);
                (Some(id), removed)
            }
            None => (None, 0),
        };
        let generation = new.generation();
        self.committed += 1;
        let label = new.label().to_owned();
        self.current = Some(new);
        let host = self.loader.host().stats();
        let retained = self.loader.retained_stats();
        log::info!(
            generation = generation,
            "generation {generation} ({label}) active ({} retired, {} stale calls rejected); {retained}",
            host.retired_generations,
            host.stale_calls
        );
        Ok(Reloaded {
            generation,
            previous,
            removed,
            retired_generations: host.retired_generations,
            stale_calls: host.stale_calls,
            retained,
        })
    }

    /// Throws the staged generation away unserved: its registrations are removed without a callback and its calls are refused
    /// from now on. Returns how many registrations it had.
    pub fn abandon(&mut self, staged: Staged<E>) -> usize {
        staged.into_module().abandon()
    }

    /// Ends the plugin: observers hear `ending(id, None)`, the serving generation's shutdown hooks and `shutdown` run, and it
    /// retires. Returns how many registrations it had.
    pub fn stop(&mut self) -> usize {
        self.current.take().map_or(0, |module| {
            let removed = module.retire();
            self.retired.push(module);
            removed
        })
    }

    /// The failure of a reload of `path`, logged: the generation that serves is still the one that serves.
    pub fn failed(&self, path: &Path, error: ReloadError) -> ReloadFailure {
        let failure = ReloadFailure {
            path: path.to_owned(),
            running: self.current.as_ref().map(NativeModule::generation),
            error,
        };
        log::error!("{failure}");
        if matches!(failure.error, ReloadError::Load(LoadError::Init { .. })) {
            log::warn!(
                "what the failed init did outside the ABI (a program it started, a file it wrote) is not undone; \
                 what it registered, claimed and wrote through the ABI was dropped"
            );
        }
        failure
    }

    /// Abandons `new`, refused before the point of no return for the reason `why` gives for its id, and builds the failure.
    fn refuse(&self, new: NativeModule<E>, why: impl FnOnce(GenerationId) -> String) -> ReloadFailure {
        let message = why(new.generation());
        new.abandon();
        self.failed(new.path(), ReloadError::Commit(message))
    }
}

#[cfg(test)]
mod tests;
