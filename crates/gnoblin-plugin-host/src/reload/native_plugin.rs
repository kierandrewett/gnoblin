//! A running native plugin: the host thread's owner of one plugin's module path, its [`Lifecycle`] and the controller its
//! reloads are requested through and reported to.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::generation::{GenerationId, PluginRef};
use crate::lifecycle::Lifecycle;
use crate::log;
use crate::native::{LoadError, NativeLoader, NativeModule};
use crate::retire::RetainedStats;

use super::{ReloadController, ReloadTrigger};

/// Why a reload did not take over.
#[derive(Debug)]
pub enum ReloadError {
    /// The new generation could not be staged: no file, not a plugin, a wrong ABI, a failing or panicking `init`, or the
    /// retire list was full.
    Load(LoadError),
    /// The staged generation could not take over. The generation was staged a moment before, on this thread, so this is a
    /// host bug rather than a property of the plugin; the old generation was not touched.
    Commit(String),
}

impl fmt::Display for ReloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReloadError::Load(error) => error.fmt(f),
            ReloadError::Commit(message) => write!(f, "the staged generation could not take over: {message}"),
        }
    }
}

impl std::error::Error for ReloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReloadError::Load(error) => Some(error),
            ReloadError::Commit(_) => None,
        }
    }
}

/// A reload that left the running generation serving.
///
/// Its text is the line the log carries, and the last error `gnoblinctl plugin list` shows:
/// `reload of /x/libplugin.so failed, still running generation 3: <reason>`.
#[derive(Debug)]
pub struct ReloadFailure {
    /// The module path.
    pub path: PathBuf,
    /// The generation that keeps serving, `None` when none was running.
    pub running: Option<GenerationId>,
    /// Why.
    pub error: ReloadError,
}

impl fmt::Display for ReloadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.running {
            Some(generation) => write!(
                f,
                "reload of {} failed, still running generation {generation}: {}",
                self.path.display(),
                self.error
            ),
            None => write!(
                f,
                "reload of {} failed, no generation is running: {}",
                self.path.display(),
                self.error
            ),
        }
    }
}

impl std::error::Error for ReloadFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// A reload that committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reloaded {
    /// The generation that is current now.
    pub generation: GenerationId,
    /// The generation it replaced, `None` when no generation was running.
    pub previous: Option<GenerationId>,
    /// How many registrations the old generation had when it retired (each one's release has run).
    pub removed: usize,
    /// Generations that have retired, in the host's count.
    pub retired_generations: u64,
    /// Calls from retired generations that were refused (`E_RETIRED`), in the host's count.
    pub stale_calls: u64,
    /// The retire list after the commit.
    pub retained: RetainedStats,
}

/// One native plugin on the host thread: what it loads, its [`Lifecycle`], and the controller it serves requests from. A host
/// runs one of these per plugin, and each reloads, fails and stops on its own.
///
/// Not `Send`: it lives on the thread that loaded the plugin, which is the host thread, and every method runs there.
pub struct NativePlugin<E: 'static> {
    path: PathBuf,
    lifecycle: Lifecycle<E>,
    controller: ReloadController,
}

impl<E: 'static> NativePlugin<E> {
    /// The plugin `plugin`, which will load `path` through `loader`, reporting to `controller`. Nothing is loaded until
    /// [`start`](Self::start).
    pub fn new(
        loader: &'static NativeLoader<E>,
        plugin: PluginRef,
        path: impl Into<PathBuf>,
        controller: ReloadController,
    ) -> Self {
        Self {
            path: path.into(),
            lifecycle: Lifecycle::new(loader, plugin),
            controller,
        }
    }

    /// The plugin this is.
    pub fn plugin(&self) -> &PluginRef {
        self.lifecycle.plugin()
    }

    /// The module path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads another file from the next reload on: a `path` that `config.kdl` changed.
    pub fn set_path(&mut self, path: impl Into<PathBuf>) {
        self.path = path.into();
    }

    /// The controller reloads are requested through and reported to.
    pub fn controller(&self) -> &ReloadController {
        &self.controller
    }

    /// The running generation, if the plugin has started and not stopped.
    pub fn current(&self) -> Option<&NativeModule<E>> {
        self.lifecycle.current()
    }

    /// The generations this plugin retired, oldest first. Each is refused every call (`E_RETIRED`); its counters are readable.
    pub fn retired(&self) -> &[NativeModule<E>] {
        self.lifecycle.retired()
    }

    /// Runs one dispatch turn through the running generation, waiting up to `timeout_ms` for work. `None` when nothing runs.
    pub fn dispatch(&self, timeout_ms: u32) -> Option<i32> {
        self.current().map(|module| module.dispatch(timeout_ms))
    }

    /// Loads the plugin for the first time ([`Lifecycle::start`]). A plugin that is running already stays as it is.
    ///
    /// # Errors
    ///
    /// [`LoadError`]: nothing was loaded and nothing is left behind.
    pub fn start(&mut self) -> Result<GenerationId, LoadError> {
        if let Some(current) = self.current() {
            return Ok(current.generation());
        }
        match self.lifecycle.start(&self.path) {
            Ok(generation) => {
                self.controller
                    .record_started(generation, self.lifecycle.loader().retained_stats());
                Ok(generation)
            }
            Err(error) => {
                self.controller.record_start_failed(error.to_string());
                Err(error)
            }
        }
    }

    /// Takes the request waiting in the controller, if there is one, and reloads for it. The host thread's loop calls this
    /// between dispatches.
    pub fn serve_requests(&mut self) -> Option<Result<Reloaded, ReloadFailure>> {
        let trigger = self.controller.take_request()?;
        Some(self.reload(trigger))
    }

    /// Replaces the running generation with a fresh load of the module file: [`Lifecycle::stage`] and then
    /// [`Lifecycle::commit`], whose docs give the order. What came of it is kept for the status. A plugin with no running
    /// generation (its start failed) is started instead.
    ///
    /// Any failure before the point of no return is an **abandon**: the old generation is untouched, the new one leaves nothing
    /// behind (what its `init` registered is removed without a callback, what it wrote is rolled back), and the failure comes
    /// back as a [`ReloadFailure`] whose text is also logged and kept for the status. No other plugin is touched either way.
    ///
    /// # Errors
    ///
    /// [`ReloadFailure`]: the running generation (if any) is still the running generation.
    pub fn reload(&mut self, trigger: ReloadTrigger) -> Result<Reloaded, ReloadFailure> {
        log::info!(
            "reloading the plugin {} from {} ({trigger})",
            self.plugin().name,
            self.path.display()
        );
        let outcome = match self.lifecycle.stage(&self.path) {
            Ok(staged) => self.lifecycle.commit(staged),
            Err(error) => Err(self.lifecycle.failed(&self.path, ReloadError::Load(error))),
        };
        match &outcome {
            Ok(reloaded) => self
                .controller
                .record_committed(trigger, reloaded.generation, reloaded.retained),
            Err(failure) => {
                self.controller
                    .record_failed(trigger, failure.to_string(), self.lifecycle.loader().retained_stats())
            }
        }
        outcome
    }

    /// Ends the plugin: the running generation's shutdown hooks run and it retires. Returns how many registrations it had.
    pub fn stop(&mut self) -> usize {
        let removed = self.lifecycle.stop();
        self.controller.record_stopped();
        removed
    }
}
