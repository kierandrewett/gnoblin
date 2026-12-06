//! The tie between the guardian and the programs it starts.
//!
//! The guardian (`gnoblin-session`'s supervisor) starts the compositor, the services role, the portal backend and the XR
//! extension with [`ARGUMENT`] followed by its own pid. A program given it calls [`tie`] before anything else: the kernel
//! then sends it `SIGTERM` when its parent dies, so a guardian killed outright, with no stop sequence, still takes them
//! with it, and a program whose guardian is already gone does not start.
//!
//! The pid is an argument and not an environment variable, so nothing a child starts inherits it: an application the
//! compositor launches, a terminal opened in the session and a `gnoblin` run from that terminal know nothing of a
//! guardian that is not their parent, and are not refused for one.
//!
//! A program a plugin starts (an autostart entry, an app from the launcher) is a third-party program, which cannot be told to
//! tie itself; the compositor reports its process group, the guardian's stop sequence ends that group instead, and a guardian
//! killed outright leaves it running (`docs/guides/autostart.md`).

use std::ffi::OsStr;

use rustix::process::{Pid, Signal};

/// The argument the guardian starts its own programs with, followed by its pid.
pub const ARGUMENT: &str = "--guardian-pid";

/// The variable the guardian gives every child: an identifier of this session that no other session has, the same for every
/// child of it. A plugin keys what it did once in the session (an autostart entry it ran) by it, so a generation of the plugin
/// that starts later in the session (a reload, the plugin turned off and on) does not do it again.
pub const SESSION_ID_VARIABLE: &str = "GNOBLIN_SESSION_ID";

/// The guardian's pid among a program's `arguments` (without the program's name): the value after [`ARGUMENT`], or
/// [`None`] when the program was not started by a guardian. Other arguments are left to the program.
///
/// # Errors
///
/// When [`ARGUMENT`] has no value, or the value is not a pid.
pub fn pid_in<I>(arguments: I) -> Result<Option<u32>, String>
where
    I: IntoIterator,
    I::Item: AsRef<OsStr>,
{
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        if argument.as_ref() != ARGUMENT {
            continue;
        }
        let value = arguments
            .next()
            .ok_or_else(|| format!("{ARGUMENT} needs the guardian's pid"))?;
        let value = value.as_ref();
        return value
            .to_str()
            .and_then(|text| text.parse::<u32>().ok())
            .filter(|pid| *pid > 0)
            .map(Some)
            .ok_or_else(|| format!("{ARGUMENT} takes a pid, not {value:?}"));
    }
    Ok(None)
}

/// Ties the calling process's life to the guardian `pid` that started it: the kernel sends the process `SIGTERM` when
/// its parent dies.
///
/// # Errors
///
/// Why the program should not run: the guardian died before the tie was made (the kernel signals only for a death
/// after it), so the process's parent is no longer `pid`; `pid` is not a pid; or the kernel refused the tie.
pub fn tie(pid: u32) -> Result<(), String> {
    let guardian = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| format!("{ARGUMENT} takes a pid, not {pid}"))?;
    rustix::process::set_parent_process_death_signal(Some(Signal::TERM))
        .map_err(|error| format!("the end of the guardian (pid {pid}) cannot be followed: {error}"))?;
    if rustix::process::getppid() != Some(guardian) {
        return Err(format!("the guardian that started this program (pid {pid}) is gone"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pid_is_the_value_after_the_argument_among_others() {
        assert_eq!(pid_in(["--session-bus-owned", ARGUMENT, "42"]), Ok(Some(42)));
        assert_eq!(pid_in([ARGUMENT, "7", "--help"]), Ok(Some(7)));
        assert_eq!(pid_in(["--session-bus-owned"]), Ok(None), "no guardian started it");
        assert_eq!(pid_in(Vec::<String>::new()), Ok(None));
    }

    #[test]
    fn an_argument_without_a_pid_is_refused() {
        for words in [
            &[ARGUMENT][..],
            &[ARGUMENT, "x"][..],
            &[ARGUMENT, "0"][..],
            &[ARGUMENT, "-3"][..],
        ] {
            let refusal = pid_in(words).expect_err("no pid");
            assert!(refusal.contains(ARGUMENT), "{refusal}");
        }
    }

    #[test]
    fn a_tie_to_a_process_that_is_not_the_parent_is_refused() {
        let parent = rustix::process::getppid().map_or(1, |pid| pid.as_raw_nonzero().get().cast_unsigned());
        let stranger = if parent == 1 { 2 } else { 1 };
        let refusal = tie(stranger).expect_err("the stranger is not this process's parent");
        assert_eq!(
            refusal,
            format!("the guardian that started this program (pid {stranger}) is gone")
        );
        assert_eq!(tie(parent), Ok(()), "the parent is followed");
        // The test process goes back to what it had: no signal when its parent ends.
        rustix::process::set_parent_process_death_signal(None).expect("the tie is undone");
    }
}
