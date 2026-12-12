//! `wake_fd`: one descriptor that says "`dispatch` has something to do", for a plugin that owns its event loop.
//!
//! A default plugin never sees the loop: the host turns `dispatch` for it. A plugin with a loop of its own (tokio, calloop, GLib, an
//! interpreter's) needs the opposite: something it can poll beside its own sources, and a promise that `dispatch(ctx, 0)` will not
//! block and will drain what made the descriptor readable. The descriptor is an epoll
//! set, which is itself pollable and is readable while any member is:
//!
//! - an **eventfd**, written by [`signal`] from `post` and `publish` and by the waiter of a program that ended (any thread), and
//!   read by [`drain`] at the start of every `dispatch`, before the mailbox is taken, so a post that arrives while `dispatch` runs
//!   signals again instead of being lost;
//! - a **timerfd**, armed for the next timer of an active generation ([`sync`]) and read by [`drain`];
//! - the **link's descriptor**, when the plugin attached to the tree: it stays readable until `dispatch`'s pump reads the link.
//!
//! All three are level triggered, so a wake that is not served is not lost, and a spurious wake costs one `dispatch(ctx, 0)` that
//! returns zero. The set is the plugin instance's, not a generation's: a reload's generation is handed a duplicate of the same open
//! file description, and the core keeps the set's members in step as the instance's link and timers change.
//!
//! `dispatch` sleeps on the same set between its turns when the link has a descriptor ([`WakeSet::sleep`]), so a quiet plugin thread
//! wakes only when the compositor sends something, a post or a publish arrives, a program ends, the next timer falls due or the
//! caller's timeout runs out. The set exists from the first turn that can sleep on it, before that turn takes the mailbox: a post
//! queued earlier is taken by the turn, and one queued later signals the set.
//!
//! The members are plain descriptors of this process; nothing here is per generation, so there is one set per process, as there is
//! one host ([`crate::registry`]).

#![allow(unsafe_code)]

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{EventfdFlags, PollFd, PollFlags, epoll, eventfd, poll};
use rustix::io::Errno;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create, timerfd_settime,
};

/// What epoll reports a member by, to tell them apart: unused beyond being distinct.
const TAG_EVENT: u64 = 1;
const TAG_TIMER: u64 = 2;
const TAG_LINK: u64 = 3;

/// The wake set of this process.
pub(crate) struct WakeSet {
    epoll: OwnedFd,
    event: OwnedFd,
    timer: OwnedFd,
    state: Mutex<WakeState>,
}

/// What the set currently holds beyond the two descriptors it owns.
#[derive(Default)]
struct WakeState {
    /// The link descriptor registered with the set, if one is.
    link: Option<RawFd>,
    /// When the timerfd is armed for, if it is.
    armed: Option<Instant>,
}

static WAKE: OnceLock<Result<WakeSet, String>> = OnceLock::new();

/// The process's wake set, made on first use.
///
/// # Errors
///
/// The kernel refused one of the descriptors (the process is out of them).
pub(crate) fn get() -> Result<&'static WakeSet, String> {
    WAKE.get_or_init(|| WakeSet::new().map_err(|error| format!("cannot make the wake descriptor: {error}")))
        .as_ref()
        .map_err(Clone::clone)
}

/// Wakes a plugin thread that sleeps on the set. Any thread. A process whose plugin thread never slept on the set and never asked for
/// the descriptor has no set, and this is free.
pub(crate) fn signal() {
    if let Some(Ok(wake)) = WAKE.get() {
        wake.signal();
    }
}

/// Whether the plugin host thread's loop runs, so a [`poke`] has a loop to end the sleep of.
static HOSTED: AtomicBool = AtomicBool::new(false);
/// Set by a [`poke`] and cleared by [`take_poke`]: the host loop has something to look at, and the dispatch that sleeps returns.
static POKED: AtomicBool = AtomicBool::new(false);

/// The plugin host thread's loop starts or ends: a poke made while it does not run is no more than a [`signal`], so a stale one does
/// not cut a later sleep short.
pub(crate) fn host_loop(running: bool) {
    HOSTED.store(running, Ordering::Release);
    POKED.store(false, Ordering::Release);
}

/// Tells the plugin host loop that something happened it has to look at (a stop, a request to reload, a plugin the budget degraded, an
/// export to call, a read of the configuration): the dispatch it sleeps in returns, and so does a sleep with no generation to
/// dispatch for. Any thread.
pub(crate) fn poke() {
    if HOSTED.load(Ordering::Acquire) {
        POKED.store(true, Ordering::Release);
        // A dispatch that sleeps on the mailbox (no link with a descriptor is attached yet) is ended there; one that sleeps on the set
        // is ended by the signal.
        crate::registry::HOST.nudge();
    }
    signal();
}

/// Whether a [`poke`] has not been taken yet: what a sleep looks at before it goes to sleep, and again when it wakes.
pub(crate) fn poked() -> bool {
    POKED.load(Ordering::Acquire)
}

/// Takes the pokes made so far. The host loop does this before it looks at what they were for, so a poke that lands while it looks
/// ends the next sleep at once.
pub(crate) fn take_poke() -> bool {
    POKED.swap(false, Ordering::AcqRel)
}

/// Reads what woke the set, so it is quiet until something else does. Plugin thread, at the start of `dispatch`.
pub(crate) fn drain() {
    if let Some(Ok(wake)) = WAKE.get() {
        wake.drain();
    }
}

/// Brings the set in step with the plugin instance: the next timer that falls due, and the link's descriptor. Plugin thread.
pub(crate) fn sync(next_timer: Option<Duration>, link: Option<BorrowedFd<'_>>) {
    if let Some(Ok(wake)) = WAKE.get() {
        wake.sync(next_timer, link);
    }
}

impl WakeSet {
    fn new() -> io::Result<Self> {
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC)?;
        let event = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        let timer = timerfd_create(
            TimerfdClockId::Monotonic,
            TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
        )?;
        epoll::add(
            &epoll,
            &event,
            epoll::EventData::new_u64(TAG_EVENT),
            epoll::EventFlags::IN,
        )?;
        epoll::add(
            &epoll,
            &timer,
            epoll::EventData::new_u64(TAG_TIMER),
            epoll::EventFlags::IN,
        )?;
        Ok(Self {
            epoll,
            event,
            timer,
            state: Mutex::new(WakeState::default()),
        })
    }

    fn signal(&self) {
        // A full counter (u64::MAX - 1 posts) would fail with EAGAIN, and then the descriptor is readable anyway.
        let _ = rustix::io::write(&self.event, &1_u64.to_ne_bytes());
    }

    fn drain(&self) {
        let mut counter = [0_u8; 8];
        let _ = rustix::io::read(&self.event, &mut counter);
        if rustix::io::read(&self.timer, &mut counter).is_ok() {
            self.state.lock().unwrap_or_else(PoisonError::into_inner).armed = None;
        }
    }

    fn sync(&self, next_timer: Option<Duration>, link: Option<BorrowedFd<'_>>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.sync_link(&mut state, link);
        self.sync_timer(&mut state, next_timer);
    }

    fn sync_link(&self, state: &mut WakeState, link: Option<BorrowedFd<'_>>) {
        let wanted = link.map(|fd| fd.as_raw_fd());
        if state.link == wanted {
            let Some(fd) = link else {
                return;
            };
            // The same number may name another descriptor: the one the set took was closed (which took it out of the set) and a
            // later link reused its number. A member takes the modify; a descriptor the set does not hold is refused, and added below.
            if epoll::modify(
                &self.epoll,
                fd,
                epoll::EventData::new_u64(TAG_LINK),
                epoll::EventFlags::IN,
            )
            .is_ok()
            {
                return;
            }
            state.link = None;
        }
        if let Some(old) = state.link.take() {
            // The old descriptor may be closed already, which removes it from the set by itself: EBADF and ENOENT are fine.
            // SAFETY: `old` is a descriptor number this set registered; `BorrowedFd` here only names it for `delete`, which
            // does not use it after the call, and a closed number is refused by the kernel, not used.
            let old = unsafe { BorrowedFd::borrow_raw(old) };
            let _ = epoll::delete(&self.epoll, old);
        }
        if let Some(fd) = link {
            match epoll::add(
                &self.epoll,
                fd,
                epoll::EventData::new_u64(TAG_LINK),
                epoll::EventFlags::IN,
            ) {
                Ok(()) => state.link = wanted,
                // The number was reused by a link that replaced one the set forgot: take it over.
                Err(Errno::EXIST) => {
                    let _ = epoll::modify(
                        &self.epoll,
                        fd,
                        epoll::EventData::new_u64(TAG_LINK),
                        epoll::EventFlags::IN,
                    );
                    state.link = wanted;
                }
                Err(_) => {}
            }
        }
    }

    fn sync_timer(&self, state: &mut WakeState, next_timer: Option<Duration>) {
        let target = next_timer.map(|due_in| Instant::now() + due_in);
        // A target within a millisecond of the armed one is the same wake: do not call the kernel for it.
        let same = match (state.armed, target) {
            (None, None) => true,
            (Some(armed), Some(target)) => {
                let (early, late) = if armed <= target {
                    (armed, target)
                } else {
                    (target, armed)
                };
                late.duration_since(early) < Duration::from_millis(1)
            }
            _ => false,
        };
        if same {
            return;
        }
        let value = match next_timer {
            // A zero value disarms, so a timer that is due now is armed for a nanosecond.
            Some(due_in) => Timespec {
                tv_sec: i64::try_from(due_in.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: if due_in.is_zero() {
                    1
                } else {
                    i64::from(due_in.subsec_nanos())
                },
            },
            None => Timespec { tv_sec: 0, tv_nsec: 0 },
        };
        let spec = Itimerspec {
            it_interval: Timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: value,
        };
        if timerfd_settime(&self.timer, TimerfdTimerFlags::empty(), &spec).is_ok() {
            state.armed = target;
        }
    }

    /// A duplicate of the set for the plugin, who closes it.
    pub(crate) fn duplicate(&self) -> io::Result<OwnedFd> {
        self.epoll.as_fd().try_clone_to_owned()
    }

    /// Sleeps until a member is readable or `timeout` passes: what `dispatch` does between turns when the link has a descriptor.
    /// Nothing is read here; the next turn's [`drain`](Self::drain) and pump read what woke it. A signal that interrupts the sleep
    /// ends it early, which the turn treats as any other wake.
    pub(crate) fn sleep(&self, timeout: Duration) {
        let mut fds = [PollFd::new(&self.epoll, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(timeout.subsec_nanos()),
        };
        let _ = poll(&mut fds, Some(&timeout));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::time::Timespec;

    use super::*;

    /// Whether `fd` is readable within `wait`.
    fn readable(fd: &OwnedFd, wait: Duration) -> bool {
        let mut fds = [PollFd::new(fd, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(wait.subsec_nanos()),
        };
        poll(&mut fds, Some(&timeout)).is_ok_and(|ready| ready > 0)
    }

    #[test]
    fn a_signal_wakes_the_set_until_it_is_drained() {
        let wake = WakeSet::new().expect("the set");
        let fd = wake.duplicate().expect("a duplicate");
        assert!(!readable(&fd, Duration::from_millis(5)), "quiet at first");
        wake.signal();
        assert!(readable(&fd, Duration::from_millis(500)), "a signal wakes it");
        assert!(
            readable(&fd, Duration::from_millis(5)),
            "level triggered: still readable"
        );
        wake.drain();
        assert!(!readable(&fd, Duration::from_millis(5)), "drained");
    }

    #[test]
    fn the_timer_wakes_the_set_when_it_falls_due() {
        let wake = WakeSet::new().expect("the set");
        let fd = wake.duplicate().expect("a duplicate");
        wake.sync(Some(Duration::from_millis(30)), None);
        assert!(!readable(&fd, Duration::from_millis(5)), "not due yet");
        assert!(readable(&fd, Duration::from_millis(2000)), "due");
        wake.drain();
        assert!(
            !readable(&fd, Duration::from_millis(5)),
            "drained, and a timer is a one-shot"
        );
        // Disarmed before it falls due: no wake.
        wake.sync(Some(Duration::from_millis(30)), None);
        wake.sync(None, None);
        assert!(!readable(&fd, Duration::from_millis(80)));
    }

    #[test]
    fn the_links_descriptor_is_a_member_while_it_is_registered() {
        let wake = WakeSet::new().expect("the set");
        let fd = wake.duplicate().expect("a duplicate");
        let link = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).expect("a stand-in link");
        wake.sync(None, Some(link.as_fd()));
        assert!(!readable(&fd, Duration::from_millis(5)));
        rustix::io::write(&link, &1_u64.to_ne_bytes()).expect("the link has bytes");
        assert!(readable(&fd, Duration::from_millis(500)), "the link wakes the set");
        let mut counter = [0_u8; 8];
        rustix::io::read(&link, &mut counter).expect("the pump reads the link");
        assert!(!readable(&fd, Duration::from_millis(5)), "the pump quietened it");
        // The link goes: its bytes no longer wake the set.
        wake.sync(None, None);
        rustix::io::write(&link, &1_u64.to_ne_bytes()).expect("more bytes");
        assert!(!readable(&fd, Duration::from_millis(20)));
    }

    #[test]
    fn a_new_link_under_the_number_of_a_closed_one_joins_the_set() {
        let wake = WakeSet::new().expect("the set");
        let fd = wake.duplicate().expect("a duplicate");
        let mut link = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).expect("the first link");
        wake.sync(None, Some(link.as_fd()));
        // The first link closes and a second one takes its number with no sync in between, as when a plugin thread ends with its
        // session attached and the next session's link gets the lowest free number.
        let second = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).expect("the second link");
        rustix::io::dup2(&second, &mut link).expect("the second link under the first one's number");
        drop(second);
        wake.sync(None, Some(link.as_fd()));
        rustix::io::write(&link, &1_u64.to_ne_bytes()).expect("the link has bytes");
        assert!(readable(&fd, Duration::from_millis(500)), "the new link wakes the set");
    }
}
