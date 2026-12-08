//! One descriptor a started program inherits under a number of the host's choosing: how a program plugin gets its end of the bridge.
//!
//! Every other descriptor of the host's process is close-on-exec, so the program inherits nothing else. The descriptor is put in place
//! between `fork` and `exec`, in the child only, so no other program the process starts meanwhile can inherit it: a copy of the bridge's
//! socket in another process would keep it open after the program died, and the host would never read the end of it.
#![allow(unsafe_code)]

use std::fmt;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::Arc;

/// A descriptor and the number the program finds it under.
#[derive(Clone)]
pub struct Inherit {
    fd: Arc<OwnedFd>,
    number: i32,
}

impl Inherit {
    /// `fd` as descriptor `number` in the program.
    pub fn new(fd: OwnedFd, number: i32) -> Inherit {
        Inherit {
            fd: Arc::new(fd),
            number,
        }
    }
}

impl fmt::Debug for Inherit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Inherit({} as {})", self.fd.as_raw_fd(), self.number)
    }
}

impl PartialEq for Inherit {
    /// The same descriptor under the same number: two spawns that pass different sockets are different spawns.
    fn eq(&self, other: &Inherit) -> bool {
        Arc::ptr_eq(&self.fd, &other.fd) && self.number == other.number
    }
}

/// Makes `command`'s program inherit `inherit`.
pub(super) fn apply(command: &mut Command, inherit: &Inherit) {
    let fd = Arc::clone(&inherit.fd);
    let number = inherit.number;
    // SAFETY: the closure runs in the child between `fork` and `exec` and calls only `dup2` and `fcntl`, which are async-signal-safe
    // system calls; it allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(move || {
            // SAFETY: `number` is a descriptor number of the child, which `dup2` replaces; it is never closed here, so the `OwnedFd`
            // naming it is forgotten.
            let mut target = std::mem::ManuallyDrop::new(OwnedFd::from_raw_fd(number));
            if fd.as_raw_fd() == number {
                // The descriptor is already under its number: only its close-on-exec flag goes.
                rustix::io::fcntl_setfd(&*target, rustix::io::FdFlags::empty())?;
            } else {
                // `dup2` gives the new number without close-on-exec.
                rustix::io::dup2(&*fd, &mut target)?;
            }
            Ok(())
        });
    }
}
