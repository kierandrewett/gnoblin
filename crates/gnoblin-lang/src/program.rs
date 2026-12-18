//! The process bridge: [`Bridge`] over `gnoblin::program`, for a process the session started as a plugin.

use std::cell::RefCell;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::OnceLock;

use gnoblin::host::Host;
use gnoblin::program::Program;
use gnoblin::{Fail, Result as Res};

use crate::{Bridge, Entry, ErrorCode};

/// The bridge of a process the session started as a plugin.
pub(crate) struct Process;

/// A plugin whose entry function ran and which the session took as ready.
struct Started {
    program: Program,
    /// [`Program::fd`], kept for as long as the process runs so [`Bridge::fd`] can lend it.
    fd: OwnedFd,
}

static STARTED: OnceLock<Started> = OnceLock::new();

thread_local! {
    /// The entry function [`Bridge::start`] was given, until `gnoblin::program::start` runs it through [`run_entry`].
    static ENTRY: RefCell<Option<Entry>> = const { RefCell::new(None) };
    /// The failure of the entry function, which `gnoblin::program::start` hands back as text only.
    static FAILED: RefCell<Option<Fail>> = const { RefCell::new(None) };
}

/// Whether the session started this process as a plugin: it gave the process its end of the bridge.
pub(crate) fn started_as_plugin() -> bool {
    std::env::var_os(gnoblin::__private::bridge::wire::FD_VARIABLE).is_some()
}

/// The entry function as `gnoblin::program::start` calls it, on the generation the session made: the generation is the current one
/// (`gnoblin::program::start` set it, as a native plugin's `init` does), and the root is the one `#[gnoblin::main]` hands a Rust plugin.
fn run_entry(host: &'static Host) -> Result<(), String> {
    let root = gnoblin::__private::root(host)?;
    let entry = ENTRY
        .take()
        .ok_or_else(|| "the plugin's entry function was not recorded".to_owned())?;
    entry(root).map_err(|fail| {
        let text = fail.to_string();
        FAILED.set(Some(fail));
        text
    })
}

impl Bridge for Process {
    fn start(&self, entry: Entry) -> Res<()> {
        if STARTED.get().is_some() {
            return Err(Fail::refused(ErrorCode::InvalidState, "the plugin started already"));
        }
        ENTRY.set(Some(entry));
        let started = gnoblin::program::start(run_entry);
        ENTRY.set(None);
        let program = started.map_err(|text| {
            FAILED
                .take()
                .unwrap_or_else(|| Fail::refused(ErrorCode::Unavailable, format!("the plugin did not start: {text}")))
        })?;
        let fd = program
            .fd()
            .map_err(|text| Fail::err(format!("the bridge's descriptor: {text}")))?;
        STARTED
            .set(Started { program, fd })
            .map_err(|_| Fail::refused(ErrorCode::InvalidState, "the plugin started already"))
    }

    fn fd(&self) -> Option<BorrowedFd<'static>> {
        STARTED.get().map(|started| started.fd.as_fd())
    }

    fn turn(&self) -> Res<bool> {
        let started = STARTED.get().ok_or_else(crate::not_running)?;
        Ok(started.program.turn(0))
    }
}
