//! A plugin that runs as a program of its own (feature `program`).
//!
//! The compositor starts the program, from a block of `config.kdl` that names it, with a socket to talk over. [`start`] connects,
//! runs the plugin's entry function and tells the compositor the plugin is ready; [`Program::run`] then serves the plugin until the
//! compositor stops it. Every class of the SDK works as it does in a native plugin; what cannot cross a process (synchronous hooks on
//! the compositor's thread, providers, served Wayland protocols) fails with `Unsupported`.
//!
//! `#[gnoblin::main]` in a binary crate writes the program's `fn main` with [`run`]. A language binding that owns an event loop of its
//! own uses [`start`], polls [`Program::fd`] and calls [`Program::turn`] when it is readable.
#![allow(unsafe_code)]

use std::os::fd::OwnedFd;

use crate::gnoblin::Host;

/// The entry function of a plugin, as the SDK calls it.
pub type Entry = fn(&'static Host) -> Result<(), String>;

/// A connected program plugin whose entry function has run.
pub struct Program {
    _private: (),
}

/// Connects to the compositor over the socket it gave this process, runs `entry` and tells the compositor the plugin is ready.
///
/// # Errors
///
/// The process was not started by the compositor as a plugin, the compositor refused it, or `entry` failed: the text says which.
pub fn start(entry: Entry) -> Result<Program, String> {
    let ctx = gnoblin_bridge_client::connect(None)?;
    crate::private::set_user(entry);
    // SAFETY: `ctx` is the context the compositor made for this program's generation, and this thread is the plugin thread.
    let rc = unsafe { crate::private::init(core::ptr::null(), ctx) };
    if rc == gnoblin_core_abi::E_OK {
        gnoblin_bridge_client::ready(rc, "");
        Ok(Program { _private: () })
    } else {
        let error = crate::private::last_error();
        gnoblin_bridge_client::ready(rc, &error);
        Err(error)
    }
}

impl Program {
    /// A descriptor that is readable while [`turn`](Self::turn) has something to do, for an event loop of the program's own.
    ///
    /// # Errors
    ///
    /// The descriptor could not be duplicated.
    pub fn fd(&self) -> Result<OwnedFd, String> {
        gnoblin_bridge_client::wake_fd()
    }

    /// Runs what the compositor sent and the posts that wait, waiting up to `timeout_ms` for the first. False once the compositor
    /// stopped the plugin or went away: the program should exit.
    pub fn turn(&self, timeout_ms: u32) -> bool {
        let _ = gnoblin_bridge_client::dispatch(timeout_ms);
        !gnoblin_bridge_client::stopped()
    }

    /// Serves the plugin until the compositor stops it.
    pub fn run(self) {
        while self.turn(u32::MAX) {}
    }
}

/// Starts the plugin and serves it until the compositor stops it; the exit code for the process: 0 when it was stopped, 1 when it
/// could not start (the reason is on standard error, which the session's log keeps).
pub fn run(entry: Entry) -> i32 {
    match start(entry) {
        Ok(program) => {
            program.run();
            0
        }
        Err(error) => {
            eprintln!("gnoblin: the plugin did not start: {error}");
            1
        }
    }
}
