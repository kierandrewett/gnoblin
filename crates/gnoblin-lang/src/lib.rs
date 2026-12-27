//! What the Python module (`crates/gnoblin-python`) and the Node addon (`crates/gnoblin-node`) share besides their bindings: starting
//! the plugin and running its turns.
//!
//! A program plugin runs as its own process and reaches the session through the process bridge. A binding's `main` calls [`start`]
//! with the plugin's entry function, then waits until [`fd`] is readable and calls [`turn`], until a turn says the session stopped the
//! plugin. Every callback the plugin gave the SDK runs inside a turn, on the thread that called [`start`].
//!
//! The bridge is behind [`Bridge`]. With the feature `program`, which both bindings turn on, a process the session started as a plugin
//! (`GNOBLIN_PLUGIN_FD` is set) talks through `gnoblin::program`. Any other process has no bridge, so [`start`], [`turn`] and [`root`]
//! fail with [`not_running`], and so does every call a binding makes into the session.

use std::cell::Cell;
use std::os::fd::BorrowedFd;

use gnoblin::{Fail, Gnoblin, Result as Res};

pub use gnoblin::__private::object::{ErrorCode, FailKind};

#[cfg(feature = "program")]
mod program;

/// A plugin's entry function, as a binding hands it to [`start`]: it runs once, with the root of the plugin's generation.
pub type Entry = Box<dyn FnOnce(&'static Gnoblin) -> Res<()>>;

/// What the process bridge gives a binding.
pub trait Bridge {
    /// Connects to the session through the socket it gave this process, runs `entry` with the root of the plugin's new generation,
    /// and tells the session whether the plugin is ready. Fails when the process was not started as a plugin, when the session refuses
    /// the plugin, or with the failure of `entry`.
    fn start(&self, entry: Entry) -> Res<()>;

    /// The descriptor that becomes readable when the session has something for the plugin; none before [`Bridge::start`].
    fn fd(&self) -> Option<BorrowedFd<'static>>;

    /// Runs what the session sent since the last turn, without waiting: the callbacks it asks for and the answers it gives. False
    /// once the session stopped the plugin, after which the binding returns from its `main`.
    fn turn(&self) -> Res<bool>;
}

/// The bridge of a process the session did not start as a plugin.
struct Outside;

impl Bridge for Outside {
    fn start(&self, _: Entry) -> Res<()> {
        Err(not_running())
    }

    fn fd(&self) -> Option<BorrowedFd<'static>> {
        None
    }

    fn turn(&self) -> Res<bool> {
        Err(not_running())
    }
}

/// The bridge this process talks to the session through: the process bridge when the session started this process as a plugin.
fn bridge() -> &'static dyn Bridge {
    #[cfg(feature = "program")]
    if program::started_as_plugin() {
        return &program::Process;
    }
    &Outside
}

thread_local! {
    /// The root of the generation [`start`] began on this thread.
    static ROOT: Cell<Option<&'static Gnoblin>> = const { Cell::new(None) };
}

/// The failure of a call into the session from a process the session did not start as a plugin.
pub fn not_running() -> Fail {
    Fail::refused(
        ErrorCode::Unavailable,
        "not running as a plugin: Gnoblin starts a program plugin from its block in config.kdl",
    )
}

/// Starts the plugin: connects to the session, runs `entry` with the root of the new generation and tells the session it is ready.
///
/// # Errors
///
/// The process was not started as a plugin ([`not_running`]), the session refused the plugin, or `entry` failed.
pub fn start(entry: impl FnOnce(&'static Gnoblin) -> Res<()> + 'static) -> Res<()> {
    bridge().start(Box::new(move |root| {
        ROOT.set(Some(root));
        entry(root)
    }))
}

/// The descriptor to wait on between turns; none before [`start`].
pub fn fd() -> Option<BorrowedFd<'static>> {
    bridge().fd()
}

/// Runs one turn, without waiting. False once the session stopped the plugin.
///
/// # Errors
///
/// The process was not started as a plugin, or the plugin has not started.
pub fn turn() -> Res<bool> {
    bridge().turn()
}

/// The root of the plugin's generation, which every class a binding makes is made from.
///
/// # Errors
///
/// The plugin has not started on this thread ([`not_running`]).
pub fn root() -> Res<&'static Gnoblin> {
    ROOT.get().ok_or_else(not_running)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_a_plugin_every_call_fails_with_not_running() {
        let ran = std::rc::Rc::new(Cell::new(false));
        let entry_ran = ran.clone();
        let started = start(move |_| {
            entry_ran.set(true);
            Ok(())
        });
        let failure = started.expect_err("a test process is not a plugin");
        assert_eq!(failure.code(), ErrorCode::Unavailable);
        assert!(failure.text().contains("not running as a plugin"), "{}", failure.text());
        assert!(!ran.get(), "the entry function never runs outside a plugin");
        assert!(root().is_err());
        assert!(turn().is_err());
        assert!(fd().is_none());
    }
}
