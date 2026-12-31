//! The retire list: the libraries of generations that stopped, kept visible and bounded until nothing can reach them.
//!
//! A native plugin generation that has retired leaves its library mapped, because the loader cannot know at that moment that
//! no code of it will run again: a thread the plugin started may still be inside it, and a thread-local destructor it
//! registered may still reach it. [`NativeLoader::sweep`](crate::native::NativeLoader::sweep) takes each library off the list
//! and unmaps it as soon as three things hold: the module is gone (the owner dropped it), the generation holds no registration
//! or post, and no thread of the process has a frame in the library (`native::quiesce`). What stays is bounded and visible:
//!
//! - it counts what it holds and adds up the size of the mappings ([`RetainedStats`], which `gnoblinctl plugin list` shows);
//! - it logs every retirement and every unloading with the running count (done by the loader);
//! - a library that a thread still runs in is looked at again after 0.1 s, 0.2 s, 0.4 s and so on up to 12.8 s, then at the
//!   next stop, reload or load of any plugin ([`RETRIES`]);
//! - a library that `dlclose` left mapped, because glibc keeps a library that a thread-local destructor of a running thread
//!   reaches, is [`Standing::Pinned`] for the life of the process;
//! - past [`RetirePolicy::max_retained`] entries it refuses the next load ([`RetireList::check_room`]) with a text that
//!   tells the user to restart, because the only way to give that memory back is to end the process.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::generation::GenerationId;

/// How many retired or failed libraries stay mapped before a load is refused.
pub const DEFAULT_MAX_RETAINED: usize = 32;

/// How many times a library that a thread still runs in is looked at again on a timer: after [`FIRST_RETRY`], and then after
/// twice as long each time (0.1 s, 0.2 s, ... 12.8 s: 25.5 s in all). A stop, a reload or a load of any plugin looks at it
/// again once more whatever came of these.
pub const RETRIES: u32 = 8;

/// The wait before the first look again.
pub const FIRST_RETRY: Duration = Duration::from_millis(100);

/// What the host does about libraries it cannot unmap yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetirePolicy {
    /// A load is refused once this many libraries are retained. At least 1: a limit of 0 would refuse the first load.
    pub max_retained: usize,
}

impl Default for RetirePolicy {
    fn default() -> Self {
        Self {
            max_retained: DEFAULT_MAX_RETAINED,
        }
    }
}

/// Why a library is on the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedWhy {
    /// Its generation ran and retired.
    Retired,
    /// Its generation was staged and then abandoned (a reload that did not commit).
    Abandoned,
    /// It was mapped and then refused: not a plugin, a wrong ABI major, or a failing `init`.
    Failed,
}

/// Where a retained library is on its way out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It is looked at again at every sweep: something may still reach it, or nothing has looked yet.
    Waiting,
    /// `dlclose` was called and the library is mapped still: glibc keeps a library for which a thread that runs still has a
    /// thread-local destructor registered (a `thread_local!` of a type that needs `Drop`, touched by the plugin's code). It
    /// goes when that thread ends, which for the plugin host thread is the end of the process.
    Pinned,
}

/// One library the host keeps mapped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retained {
    /// The `dlopen` handle.
    pub handle: usize,
    /// The module path as asked for.
    pub path: PathBuf,
    /// The label the plugin gave its entry descriptor, empty when it never got that far.
    pub label: String,
    /// Why it is kept.
    pub why: RetainedWhy,
    /// The size of the mapped file, the most address space it holds.
    pub mapped_bytes: u64,
    /// The generation whose code the library holds; `None` for a library that never made one (not a plugin).
    pub generation: Option<GenerationId>,
    /// The addresses of the mapping, `[start, end)`; `None` when the dynamic loader could not say. A library without them is
    /// never unloaded, because no thread can be shown to be outside it.
    pub span: Option<(usize, usize)>,
    /// Whether its owner has let go of it: nothing of the host will call into it again. Only a released library is unloaded.
    pub released: bool,
    /// Where it is on its way out.
    pub standing: Standing,
    /// How many looks found a thread that may still run in it.
    pub attempts: u32,
    /// When it is looked at again on a timer; `None` once [`RETRIES`] were used up, or before the first look.
    pub retry_at: Option<Instant>,
}

impl Retained {
    /// An entry that is waiting to be released: nothing has looked at it yet.
    pub fn new(handle: usize, path: PathBuf, label: String, why: RetainedWhy, mapped_bytes: u64) -> Self {
        Self {
            handle,
            path,
            label,
            why,
            mapped_bytes,
            generation: None,
            span: None,
            released: false,
            standing: Standing::Waiting,
            attempts: 0,
            retry_at: None,
        }
    }
}

/// What a sweep needs to know about a library to decide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The `dlopen` handle.
    pub handle: usize,
    /// The generation whose code it holds.
    pub generation: Option<GenerationId>,
    /// The addresses of the mapping.
    pub span: Option<(usize, usize)>,
    /// The plugin's label.
    pub label: String,
}

/// What `gnoblinctl plugin list` shows about retention.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetainedStats {
    /// Libraries kept mapped now.
    pub count: usize,
    /// The size of their files added up: an upper bound of the address space they hold (clean file pages).
    pub mapped_bytes: u64,
    /// The limit past which a load is refused.
    pub max_retained: usize,
    /// Libraries unmapped since the process started.
    pub unloaded: usize,
    /// Of those kept, the ones `dlclose` could not unmap ([`Standing::Pinned`]).
    pub pinned: usize,
}

impl fmt::Display for RetainedStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} of {} retired plugin libraries retained ({} mapped",
            self.count,
            self.max_retained,
            human_bytes(self.mapped_bytes)
        )?;
        if self.pinned > 0 {
            write!(f, ", {} pinned by a thread-local destructor", self.pinned)?;
        }
        if self.unloaded > 0 {
            write!(f, ", {} unloaded", self.unloaded)?;
        }
        write!(f, ")")
    }
}

/// `1.5 MiB`, `812 KiB`, `0 B`: enough to read a log line.
fn human_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    if bytes >= MIB {
        let tenths = bytes * 10 / MIB;
        format!("{}.{} MiB", tenths / 10, tenths % 10)
    } else if bytes >= KIB {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// The list is full: the next load is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomError {
    /// Libraries retained.
    pub retained: usize,
    /// The limit.
    pub max: usize,
}

struct RetainedInner {
    policy: RetirePolicy,
    entries: Vec<Retained>,
    unloaded: usize,
}

/// The libraries a host keeps mapped.
pub struct RetireList {
    inner: Mutex<RetainedInner>,
}

impl Default for RetireList {
    fn default() -> Self {
        Self::new()
    }
}

/// The wait before look number `attempts` (1 is the first), or `None` once the timer has had its [`RETRIES`].
fn retry_after(attempts: u32) -> Option<Duration> {
    (1..=RETRIES)
        .contains(&attempts)
        .then(|| FIRST_RETRY * 2u32.pow(attempts - 1))
}

impl RetireList {
    /// An empty list under the default policy.
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(RetainedInner {
                policy: RetirePolicy {
                    max_retained: DEFAULT_MAX_RETAINED,
                },
                entries: Vec::new(),
                unloaded: 0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, RetainedInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The policy in force.
    pub fn policy(&self) -> RetirePolicy {
        self.lock().policy
    }

    /// Replaces the policy. A `max_retained` of 0 is raised to 1.
    pub fn set_policy(&self, policy: RetirePolicy) {
        self.lock().policy = RetirePolicy {
            max_retained: policy.max_retained.max(1),
        };
    }

    /// Whether another library may be mapped.
    ///
    /// # Errors
    ///
    /// [`RoomError`] when the list already holds [`RetirePolicy::max_retained`] libraries.
    pub fn check_room(&self) -> Result<(), RoomError> {
        let inner = self.lock();
        if inner.entries.len() >= inner.policy.max_retained {
            return Err(RoomError {
                retained: inner.entries.len(),
                max: inner.policy.max_retained,
            });
        }
        Ok(())
    }

    /// Keeps a library mapped (until a sweep unmaps it) and returns the numbers after adding it.
    pub fn retain(&self, entry: Retained) -> RetainedStats {
        let mut inner = self.lock();
        inner.entries.push(entry);
        Self::stats_of(&inner)
    }

    /// Says that the owner of the library `handle` has let go of it: nothing of the host will call into it again, so a sweep may
    /// unmap it once nothing can reach it. A handle that is not retained is ignored.
    pub fn hand_over(&self, handle: usize) {
        if let Some(entry) = self.lock().entries.iter_mut().find(|entry| entry.handle == handle) {
            entry.released = true;
        }
    }

    /// The libraries a sweep may try: released, and not pinned.
    pub fn candidates(&self) -> Vec<Candidate> {
        self.lock()
            .entries
            .iter()
            .filter(|entry| entry.released && entry.standing == Standing::Waiting)
            .map(|entry| Candidate {
                handle: entry.handle,
                generation: entry.generation,
                span: entry.span,
                label: entry.label.clone(),
            })
            .collect()
    }

    /// Notes that a sweep found something that may still reach the library `handle`, and arms its next look on a timer. Returns
    /// how many looks have found it so far.
    pub fn note_busy(&self, handle: usize, now: Instant) -> u32 {
        let mut inner = self.lock();
        let Some(entry) = inner.entries.iter_mut().find(|entry| entry.handle == handle) else {
            return 0;
        };
        entry.attempts += 1;
        entry.retry_at = retry_after(entry.attempts).map(|wait| now + wait);
        entry.attempts
    }

    /// Notes that `dlclose` left the library `handle` mapped: it stays for the life of the process.
    pub fn pin(&self, handle: usize) {
        if let Some(entry) = self.lock().entries.iter_mut().find(|entry| entry.handle == handle) {
            entry.standing = Standing::Pinned;
            entry.retry_at = None;
        }
    }

    /// Takes a library off the list because it was unmapped, counting it as unloaded. `None` when the handle is not on the list.
    pub fn unloaded(&self, handle: usize) -> Option<Retained> {
        let mut inner = self.lock();
        let at = inner.entries.iter().position(|entry| entry.handle == handle)?;
        inner.unloaded += 1;
        Some(inner.entries.remove(at))
    }

    /// When the next library that a thread still runs in is looked at again, if one waits for that.
    pub fn next_retry(&self) -> Option<Instant> {
        self.lock()
            .entries
            .iter()
            .filter(|entry| entry.released && entry.standing == Standing::Waiting)
            .filter_map(|entry| entry.retry_at)
            .min()
    }

    /// Whether some released library is due for a look on the timer at `now`.
    pub fn is_due(&self, now: Instant) -> bool {
        self.next_retry().is_some_and(|at| at <= now)
    }

    /// The numbers `gnoblinctl plugin list` shows.
    pub fn stats(&self) -> RetainedStats {
        Self::stats_of(&self.lock())
    }

    fn stats_of(inner: &RetainedInner) -> RetainedStats {
        RetainedStats {
            count: inner.entries.len(),
            mapped_bytes: inner.entries.iter().map(|entry| entry.mapped_bytes).sum(),
            max_retained: inner.policy.max_retained,
            unloaded: inner.unloaded,
            pinned: inner
                .entries
                .iter()
                .filter(|entry| entry.standing == Standing::Pinned)
                .count(),
        }
    }

    /// A copy of the list, oldest first, for a diagnostic listing.
    pub fn entries(&self) -> Vec<Retained> {
        self.lock().entries.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(handle: usize, bytes: u64) -> Retained {
        Retained::new(
            handle,
            PathBuf::from(format!("/plugins/{handle}.so")),
            format!("plugin{handle}"),
            RetainedWhy::Retired,
            bytes,
        )
    }

    #[test]
    fn the_default_policy_keeps_32() {
        let policy = RetirePolicy::default();
        assert_eq!(policy.max_retained, 32);
        assert_eq!(RetireList::new().policy(), policy);
    }

    #[test]
    fn the_count_and_the_mapped_size_are_added_up_as_libraries_are_retained() {
        let list = RetireList::new();
        assert_eq!(list.stats().count, 0);
        list.retain(entry(1, 1000));
        let stats = list.retain(entry(2, 2500));
        assert_eq!((stats.count, stats.mapped_bytes, stats.max_retained), (2, 3500, 32));
        assert_eq!(list.stats(), stats);
        assert_eq!(list.entries().len(), 2);
    }

    #[test]
    fn a_load_is_refused_once_the_limit_is_reached_and_not_before() {
        let list = RetireList::new();
        list.set_policy(RetirePolicy { max_retained: 3 });
        for handle in 1..=3 {
            assert_eq!(list.check_room(), Ok(()), "room for load {handle}");
            list.retain(entry(handle, 10));
        }
        assert_eq!(list.check_room(), Err(RoomError { retained: 3, max: 3 }));
    }

    #[test]
    fn a_limit_of_zero_is_raised_so_the_first_load_is_never_refused() {
        let list = RetireList::new();
        list.set_policy(RetirePolicy { max_retained: 0 });
        assert_eq!(list.policy().max_retained, 1);
        assert_eq!(list.check_room(), Ok(()));
    }

    #[test]
    fn an_unloaded_library_makes_room_and_is_counted() {
        let list = RetireList::new();
        list.set_policy(RetirePolicy { max_retained: 1 });
        list.retain(entry(7, 4096));
        assert!(list.check_room().is_err());
        assert_eq!(
            list.unloaded(99).map(|e| e.handle),
            None,
            "a handle that is not retained"
        );
        let unloaded = list.unloaded(7).expect("retained");
        assert_eq!(unloaded.mapped_bytes, 4096);
        assert_eq!(list.check_room(), Ok(()));
        let stats = list.stats();
        assert_eq!((stats.count, stats.mapped_bytes, stats.unloaded), (0, 0, 1));
    }

    #[test]
    fn only_a_released_library_that_is_not_pinned_is_a_candidate() {
        let list = RetireList::new();
        list.retain(entry(1, 10));
        list.retain(entry(2, 10));
        list.retain(entry(3, 10));
        assert!(list.candidates().is_empty(), "nothing was released");
        list.hand_over(1);
        list.hand_over(2);
        list.hand_over(99);
        list.pin(2);
        let handles: Vec<usize> = list.candidates().iter().map(|candidate| candidate.handle).collect();
        assert_eq!(handles, [1], "2 is pinned, 3 was not released, 99 is not on the list");
        assert_eq!(list.stats().pinned, 1);
    }

    #[test]
    fn a_library_a_thread_still_runs_in_is_looked_at_again_after_twice_as_long_until_the_retries_are_used() {
        let list = RetireList::new();
        list.retain(entry(5, 10));
        list.hand_over(5);
        assert_eq!(list.next_retry(), None, "no look found it busy yet");
        let start = Instant::now();
        let mut waits = Vec::new();
        for attempt in 1..=RETRIES {
            assert_eq!(list.note_busy(5, start), attempt);
            waits.push(list.next_retry().expect("armed").duration_since(start));
        }
        let expected: Vec<Duration> = (0..RETRIES).map(|n| FIRST_RETRY * 2u32.pow(n)).collect();
        assert_eq!(waits, expected);
        assert_eq!(waits.last().copied(), Some(Duration::from_millis(12_800)));
        assert_eq!(list.note_busy(5, start), RETRIES + 1);
        assert_eq!(
            list.next_retry(),
            None,
            "the timer gave up; a stop, reload or load looks again"
        );
        assert!(!list.is_due(start + Duration::from_secs(3600)));
        assert_eq!(list.candidates().len(), 1, "and it is still a candidate for that look");
    }

    #[test]
    fn the_status_line_names_the_count_the_limit_the_size_and_what_could_not_be_unmapped() {
        let list = RetireList::new();
        list.retain(entry(1, 3 * 1024 * 1024 / 2));
        list.retain(entry(2, 812 * 1024));
        assert_eq!(
            list.stats().to_string(),
            "2 of 32 retired plugin libraries retained (2.2 MiB mapped)"
        );
        list.unloaded(1);
        assert_eq!(
            list.stats().to_string(),
            "1 of 32 retired plugin libraries retained (812 KiB mapped, 1 unloaded)"
        );
        list.pin(2);
        assert_eq!(
            list.stats().to_string(),
            "1 of 32 retired plugin libraries retained (812 KiB mapped, 1 pinned by a thread-local destructor, 1 unloaded)"
        );
        assert_eq!(human_bytes(0), "0 B");
    }
}
