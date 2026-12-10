//! One descriptor a started program inherits under a number of the host's choosing: how a program plugin gets its end of the bridge.
//!
//! Every program the host starts gets a clean descriptor table: between `fork` and `exec`, in the child only, every descriptor from 3 up is
//! marked close-on-exec, so a descriptor the host's own launcher leaked (a pipe the session was started with, say) never reaches a program
//! a plugin starts. Only then is the one `Inherit` put in place. Doing it in the child only means no other program the process starts
//! meanwhile can inherit a copy: a copy of the bridge's socket in another process would keep it open after the program died, and the host
//! would never read the end of it.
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

/// The most descriptors the fallback marks one by one. A soft limit above this is cut to it, so a huge limit does not make every spawn
/// on an old kernel walk millions of numbers. Descriptors at or above the cap keep their flags on such a kernel.
const FALLBACK_DESCRIPTOR_CAP: libc::rlim_t = 65_536;

/// The number the fallback marks descriptors below: the soft `RLIMIT_NOFILE`, capped. Read in the parent, before the spawn, so the child
/// calls no `getrlimit`.
fn descriptor_end() -> libc::c_int {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `getrlimit` writes into `limit`, a valid `rlimit` this function exclusively borrows.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return FALLBACK_DESCRIPTOR_CAP as libc::c_int;
    }
    limit.rlim_cur.min(FALLBACK_DESCRIPTOR_CAP) as libc::c_int
}

/// Makes `command`'s program start with a clean descriptor table, and inherit `inherit` when one is given.
pub(super) fn apply(command: &mut Command, inherit: Option<&Inherit>) {
    let inherit = inherit.cloned();
    let end = descriptor_end();
    // SAFETY: the closure runs in the child between `fork` and `exec` and calls only `syscall(close_range)`, `fcntl`, `dup2` and `fcntl`,
    // which are async-signal-safe system calls; it allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(move || {
            // SAFETY: `close_range` and `fcntl(F_SETFD)` only set the close-on-exec flag of descriptors 3 and up in this child; neither
            // closes one, so no descriptor is invalidated. A failure of either is not an error of the spawn: a descriptor without the flag
            // stays open in the program, and that is the only effect.
            if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) != 0 {
                // No close_range (a kernel before 5.11, or one that refuses the flag): mark each descriptor below `end`. EBADF, a number
                // that is not open, is expected and ignored.
                for fd in 3..end {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
            }
            if let Some(inherit) = &inherit {
                let fd = &inherit.fd;
                let number = inherit.number;
                // SAFETY: `number` is a descriptor number of the child, which `dup2` replaces; it is never closed here, so the `OwnedFd`
                // naming it is forgotten.
                let mut target = std::mem::ManuallyDrop::new(OwnedFd::from_raw_fd(number));
                if fd.as_raw_fd() == number {
                    // The descriptor is already under its number: only its close-on-exec flag goes.
                    rustix::io::fcntl_setfd(&*target, rustix::io::FdFlags::empty())?;
                } else {
                    // `dup2` gives the new number without close-on-exec.
                    rustix::io::dup2(&**fd, &mut target)?;
                }
            }
            Ok(())
        });
    }
}
