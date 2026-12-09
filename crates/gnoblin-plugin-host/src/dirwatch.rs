//! Directory watches for the whole process: one inotify instance and one thread, named `gnoblin-watch`, serve every watcher.
//!
//! A [`Subscription`] is one watcher's place on that thread: a [`Listener`] that is told what happened, and the set of
//! directories it follows. Several subscriptions may follow one directory; the operating system keeps one watch for it and
//! the thread tells each subscription under the name that subscription gave the directory. A watcher costs a descriptor-free
//! entry in a table, not a thread and an inotify instance, so thirty plugins that live in one directory are one watch.
//!
//! The thread sleeps in `poll` on the inotify descriptor and on an event descriptor that says the table changed, with a timeout
//! only while a listener has a [`deadline`](Listener::deadline) (a debounce that has not run out). With nothing to wait for it
//! does not wake. It ends when the last subscription is dropped, and the next subscription starts a new one.
//!
//! A watch asks the kernel only for events that change a directory or what is in it ([`Scope::Entries`]): entries made, removed
//! and renamed, files written (and closed after a write) and attributes changed, and the end of the directory itself. Opening and
//! reading a file, or listing a directory, makes no event, so a directory that other programs read all day does not wake the
//! thread. A directory that is only on the way to what is watched is followed for its own end alone ([`Scope::Itself`]): its
//! entries can come and go without a wake.
//!
//! The watch is on a directory, not on a file, because an editor that saves by renaming a new file over the old one replaces the
//! inode a file watch would hold. An event names the entry it concerns: the directory joined with the entry's name, or the
//! directory itself for an event about the directory (`DELETE_SELF`, `MOVE_SELF`, an attribute change).

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

use crate::log;

/// What a watch asks the kernel for: everything that changes a directory or its entries, and nothing that only looks at them.
const ENTRIES: WatchFlags = WatchFlags::ATTRIB
    .union(WatchFlags::CREATE)
    .union(WatchFlags::DELETE)
    .union(WatchFlags::CLOSE_WRITE)
    .union(WatchFlags::MODIFY)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF);

/// What a watch asks for of a directory that is only on the way: that it is removed or moved.
const ITSELF: WatchFlags = WatchFlags::DELETE_SELF.union(WatchFlags::MOVE_SELF);

/// What a watch follows of a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The directory and what is in it: an entry made, written, removed, renamed or given other attributes, and the directory's
    /// own removal, move or attribute change. For a directory that holds what the watcher reads, or where it will appear.
    Entries,
    /// The directory itself: its removal or move, and nothing about its entries. For a directory that is only on the way to
    /// what is watched: a change of the entry that leads on is seen through the watch of the directory below it.
    Itself,
}

impl Scope {
    fn mask(self) -> WatchFlags {
        match self {
            Scope::Entries => ENTRIES,
            Scope::Itself => ITSELF,
        }
    }
}

/// What happened, as a [`Listener`] is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// This path changed: an entry of a watched directory (a file or a directory made, written, removed, renamed or given other
    /// attributes), or the watched directory itself.
    Changed(PathBuf),
    /// Events may have been lost (the kernel's queue overflowed, or the thread could not read it), or the listener asked
    /// ([`WatchHandle::rescan`]): anything may have changed.
    Rescan,
}

/// What a watcher is: a receiver of [`Notice`]s that runs on the watcher thread, so it must not block.
///
/// A listener may call its own [`WatchHandle`], start and drop other subscriptions, and post to a controller or a channel. It must not
/// wait for another thread that waits for a subscription to end.
pub trait Listener: Send + 'static {
    /// Something happened. `now` is when the thread looked.
    fn notice(&mut self, notice: Notice, now: Instant);

    /// When [`tick`](Self::tick) wants to run, if it does: the thread sleeps until then at the longest.
    fn deadline(&self) -> Option<Instant> {
        None
    }

    /// The [`deadline`](Self::deadline) is reached.
    fn tick(&mut self, _now: Instant) {}
}

/// One watcher's place on the watcher thread. Dropping it ends the watch: its directories are released and, once the drop returns,
/// its listener is not called again.
pub struct Subscription {
    handle: WatchHandle,
    entry: Arc<Entry>,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("id", &self.handle.id)
            .field("directories", &self.handle.directories())
            .finish()
    }
}

impl Subscription {
    /// Starts a watcher whose listener `make` builds from the handle it will watch through. Nothing is watched yet: that is
    /// [`WatchHandle::watch`]. `make` runs while the watcher thread's table is locked and must only build the listener.
    ///
    /// # Errors
    ///
    /// The inotify instance, its event descriptor or the watcher thread cannot be made.
    pub fn new<L: Listener>(make: impl FnOnce(WatchHandle) -> L) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut make = Some(make);
        loop {
            let hub = Hub::current()?;
            let handle = WatchHandle {
                hub: Arc::clone(&hub),
                id,
            };
            let mut registry = hub.lock();
            if registry.closed {
                // The last watcher of that thread ended between the lookup and now: the next lookup starts another.
                continue;
            }
            let Some(make) = make.take() else {
                unreachable!("a subscription is registered once");
            };
            let entry = Arc::new(Entry {
                live: AtomicBool::new(true),
                listener: Mutex::new(Box::new(make(handle.clone()))),
            });
            registry.subs.insert(
                id,
                Sub {
                    entry: Arc::clone(&entry),
                    dirs: BTreeMap::new(),
                },
            );
            drop(registry);
            return Ok(Self { handle, entry });
        }
    }

    /// The handle the watcher watches through.
    #[must_use]
    pub fn handle(&self) -> &WatchHandle {
        &self.handle
    }
}

impl std::ops::Deref for Subscription {
    type Target = WatchHandle;

    fn deref(&self) -> &WatchHandle {
        &self.handle
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.entry.live.store(false, Ordering::Release);
        let hub = &self.handle.hub;
        {
            let mut registry = hub.lock();
            if let Some(sub) = registry.subs.remove(&self.handle.id) {
                for (dir, wd) in sub.dirs {
                    registry.release(&hub.inotify, self.handle.id, &dir, wd);
                }
            }
            if registry.subs.is_empty() {
                registry.closed = true;
                hub.wake();
            }
        }
        // A call that is running finishes before the drop returns; none starts after.
        drop(self.entry.listener.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

/// How a listener, or the code that owns its subscription, changes what the subscription watches. Cloning it is cheap; it does not
/// keep the subscription alive, and once the subscription is dropped every call on it fails.
#[derive(Clone)]
pub struct WatchHandle {
    hub: Arc<Hub>,
    id: u64,
}

impl std::fmt::Debug for WatchHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchHandle").field("id", &self.id).finish()
    }
}

impl WatchHandle {
    /// Watches the directory `dir` (a path that resolves to a directory, followed through links), under that name, for what
    /// `scope` says.
    ///
    /// A directory already watched under this name is watched again from the directory the path names now, and with the new
    /// scope: that is how a directory removed and made again at the same path is followed, and how a directory that was only on
    /// the way comes to hold what is read.
    ///
    /// # Errors
    ///
    /// The directory cannot be watched: it is not there, it cannot be read, or the limit of watches is reached.
    pub fn watch(&self, dir: &Path, scope: Scope) -> io::Result<()> {
        let mask = scope.mask();
        let mut registry = self.hub.lock();
        if !registry.subs.contains_key(&self.id) {
            return Err(ended());
        }
        // The table is locked across the call, so an event for the new watch finds its place when the thread reads it. Another
        // follower of the directory keeps its events: the mask is added to, and narrowed again by `settle`.
        let wd = inotify::add_watch(&self.hub.inotify, dir, mask | WatchFlags::MASK_ADD).map_err(describe)?;
        // The kernel may hold events the thread has not read yet, which happened before this watcher joined: they are for the followers
        // there are now. Read after this watcher is in the table, they would be its own. (Another watcher of the plugins' directory
        // saw a neighbour's write that was made before it asked, and asked for a reload of a plugin that had not changed.)
        let mut backlog = Vec::new();
        self.hub
            .read_events(&mut registry, &mut [MaybeUninit::<u8>::uninit(); 8192], &mut backlog);
        if !backlog.is_empty() {
            registry.backlog.append(&mut backlog);
            self.hub.wake();
        }
        let old = registry
            .subs
            .get_mut(&self.id)
            .and_then(|sub| sub.dirs.insert(dir.to_path_buf(), wd));
        if let Some(old) = old
            && old != wd
        {
            registry.release(&self.hub.inotify, self.id, dir, old);
        }
        let kernel = registry.watches.entry(wd).or_insert_with(|| Kernel {
            mask: WatchFlags::empty(),
            followers: Vec::new(),
        });
        kernel.mask |= mask;
        match kernel
            .followers
            .iter_mut()
            .find(|follower| follower.id == self.id && follower.dir == dir)
        {
            Some(follower) => follower.mask = mask,
            None => kernel.followers.push(Follower {
                id: self.id,
                dir: dir.to_path_buf(),
                mask,
            }),
        }
        registry.settle(&self.hub.inotify, wd, dir);
        Ok(())
    }

    /// Stops watching `dir`, a path given to [`watch`](Self::watch). A directory not watched is left alone.
    pub fn unwatch(&self, dir: &Path) {
        let mut registry = self.hub.lock();
        let Some(wd) = registry.subs.get_mut(&self.id).and_then(|sub| sub.dirs.remove(dir)) else {
            return;
        };
        registry.release(&self.hub.inotify, self.id, dir, wd);
    }

    /// The directories watched now, sorted. A directory the kernel stopped watching (it was removed) is not in the list.
    #[must_use]
    pub fn directories(&self) -> Vec<PathBuf> {
        self.hub
            .lock()
            .subs
            .get(&self.id)
            .map(|sub| sub.dirs.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Asks the watcher thread to tell the listener [`Notice::Rescan`]: a listener that has to look at the file system once it
    /// has placed its watches says so this way.
    pub fn rescan(&self) {
        self.hub.lock().rescans.push(self.id);
        self.hub.wake();
    }
}

/// What the thread keeps for each subscription.
struct Entry {
    /// Cleared when the subscription is dropped; a call not started yet is skipped.
    live: AtomicBool,
    listener: Mutex<Box<dyn Listener>>,
}

impl Entry {
    fn listener(&self) -> MutexGuard<'_, Box<dyn Listener>> {
        self.listener.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Sub {
    entry: Arc<Entry>,
    /// The directories of the subscription as it named them, each with the kernel's watch for it.
    dirs: BTreeMap<PathBuf, i32>,
}

/// One subscription's hold on a kernel watch: the name it gave the directory and what it follows of it.
struct Follower {
    id: u64,
    dir: PathBuf,
    mask: WatchFlags,
}

/// A kernel watch: the events it reports (the union of what its followers follow) and who follows it.
struct Kernel {
    mask: WatchFlags,
    followers: Vec<Follower>,
}

#[derive(Default)]
struct Registry {
    /// The last subscription ended: no one may join, and the thread ends.
    closed: bool,
    subs: HashMap<u64, Sub>,
    watches: HashMap<i32, Kernel>,
    /// Subscriptions that asked for a [`Notice::Rescan`].
    rescans: Vec<u64>,
    /// Notices for events read ahead of the thread, by a watcher that joined a directory: each is for the followers there were when the
    /// event happened. The thread delivers them first.
    backlog: Vec<(Arc<Entry>, Notice)>,
}

impl Registry {
    /// `id` stops following the kernel watch `wd` under the name `dir`; the watch ends with its last follower and narrows to
    /// what the others follow.
    fn release(&mut self, inotify: &OwnedFd, id: u64, dir: &Path, wd: i32) {
        let Some(kernel) = self.watches.get_mut(&wd) else {
            return;
        };
        kernel
            .followers
            .retain(|follower| !(follower.id == id && follower.dir == dir));
        match kernel.followers.first().map(|follower| follower.dir.clone()) {
            Some(first) => self.settle(inotify, wd, &first),
            None => {
                self.watches.remove(&wd);
                // The directory may be gone already, and the kernel dropped the watch with it.
                let _ = inotify::remove_watch(inotify, wd);
            }
        }
    }

    /// Makes the kernel's mask for `wd` what its followers follow, no more: a directory that was followed for its entries by
    /// someone who is gone stops waking the thread for them. `dir` is a path that names the directory.
    fn settle(&mut self, inotify: &OwnedFd, wd: i32, dir: &Path) {
        let Some(kernel) = self.watches.get_mut(&wd) else {
            return;
        };
        let wanted = kernel
            .followers
            .iter()
            .fold(WatchFlags::empty(), |all, follower| all | follower.mask);
        if wanted != kernel.mask && inotify::add_watch(inotify, dir, wanted).is_ok_and(|same| same == wd) {
            kernel.mask = wanted;
        }
    }

    /// The kernel ended the watch `wd` (the directory was removed, or its file system went): its followers no longer have it.
    fn forget(&mut self, wd: i32) {
        let Some(kernel) = self.watches.remove(&wd) else {
            return;
        };
        for follower in kernel.followers {
            if let Some(sub) = self.subs.get_mut(&follower.id)
                && sub.dirs.get(&follower.dir) == Some(&wd)
            {
                sub.dirs.remove(&follower.dir);
            }
        }
    }
}

/// The inotify instance, the thread that reads it and the table of who follows what.
struct Hub {
    inotify: OwnedFd,
    /// Written to wake the thread: the table changed in a way it has to look at.
    wake: OwnedFd,
    registry: Mutex<Registry>,
}

impl Hub {
    /// The hub the process uses now, started if there is none or the last one ended.
    fn current() -> io::Result<Arc<Hub>> {
        static CURRENT: Mutex<Weak<Hub>> = Mutex::new(Weak::new());
        let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hub) = current.upgrade()
            && !hub.lock().closed
        {
            return Ok(hub);
        }
        let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).map_err(|errno| match errno {
            Errno::MFILE => {
                io::Error::other("the limit of inotify instances (fs.inotify.max_user_instances) is reached")
            }
            other => io::Error::from(other),
        })?;
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).map_err(io::Error::from)?;
        let hub = Arc::new(Hub {
            inotify,
            wake,
            registry: Mutex::new(Registry::default()),
        });
        let runs = Arc::clone(&hub);
        std::thread::Builder::new()
            .name("gnoblin-watch".to_owned())
            .spawn(move || runs.run())?;
        *current = Arc::downgrade(&hub);
        Ok(hub)
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
    }

    /// The thread: sleeps until the kernel reports an event, the table changes or a listener's deadline arrives, and serves each.
    fn run(&self) {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 8192];
        loop {
            let timeout = self.next_deadline().map(|deadline| {
                let left = deadline.saturating_duration_since(Instant::now());
                Timespec {
                    tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
                    tv_nsec: i64::from(left.subsec_nanos()),
                }
            });
            let mut fds = [
                PollFd::new(&self.inotify, PollFlags::IN),
                PollFd::new(&self.wake, PollFlags::IN),
            ];
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(errno) => {
                    log::error!("the file watcher thread stops: {}", io::Error::from(errno));
                    self.lock().closed = true;
                    return;
                }
            }
            let inotify_ready = fds[0].revents().contains(PollFlags::IN);
            if fds[1].revents().contains(PollFlags::IN) {
                let mut counter = [0_u8; 8];
                let _ = rustix::io::read(&self.wake, &mut counter);
            }
            let mut notices = Vec::new();
            {
                let mut registry = self.lock();
                if registry.closed {
                    return;
                }
                notices.append(&mut registry.backlog);
                for id in std::mem::take(&mut registry.rescans) {
                    if let Some(sub) = registry.subs.get(&id) {
                        notices.push((Arc::clone(&sub.entry), Notice::Rescan));
                    }
                }
                if inotify_ready {
                    self.read_events(&mut registry, &mut buffer, &mut notices);
                }
            }
            let now = Instant::now();
            for (entry, notice) in notices {
                if entry.live.load(Ordering::Acquire) {
                    guarded(&entry, |listener| listener.notice(notice, now));
                }
            }
            for entry in self.entries() {
                if entry.live.load(Ordering::Acquire) {
                    guarded(&entry, |listener| {
                        if listener.deadline().is_some_and(|deadline| deadline <= now) {
                            listener.tick(now);
                        }
                    });
                }
            }
        }
    }

    /// Reads every event the kernel has and turns each into the notices of the subscriptions that follow its watch.
    fn read_events(
        &self,
        registry: &mut Registry,
        buffer: &mut [MaybeUninit<u8>],
        notices: &mut Vec<(Arc<Entry>, Notice)>,
    ) {
        let mut reader = inotify::Reader::new(&self.inotify, buffer);
        loop {
            let event = match reader.next() {
                Ok(event) => event,
                Err(Errno::AGAIN) => return,
                Err(Errno::INTR) => continue,
                Err(errno) => {
                    log::warn!(
                        "the file watcher cannot read its events, so every watcher rescans: {}",
                        io::Error::from(errno)
                    );
                    notices.extend(
                        registry
                            .subs
                            .values()
                            .map(|sub| (Arc::clone(&sub.entry), Notice::Rescan)),
                    );
                    return;
                }
            };
            let flags = event.events();
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                notices.extend(
                    registry
                        .subs
                        .values()
                        .map(|sub| (Arc::clone(&sub.entry), Notice::Rescan)),
                );
                continue;
            }
            if flags.contains(ReadFlags::IGNORED) {
                registry.forget(event.wd());
                continue;
            }
            let name = event.file_name().map(|name| OsStr::from_bytes(name.to_bytes()));
            for follower in registry
                .watches
                .get(&event.wd())
                .into_iter()
                .flat_map(|kernel| &kernel.followers)
            {
                // A follower of the directory's own end is not told of its entries, when another follower made the kernel report them.
                if follower.mask.bits() & flags.bits() == 0 {
                    continue;
                }
                let (id, dir) = (&follower.id, &follower.dir);
                let Some(sub) = registry.subs.get(id) else {
                    continue;
                };
                let path = name.map_or_else(|| dir.clone(), |name| dir.join(name));
                notices.push((Arc::clone(&sub.entry), Notice::Changed(path)));
            }
        }
    }

    /// The subscriptions as they are now.
    fn entries(&self) -> Vec<Arc<Entry>> {
        self.lock().subs.values().map(|sub| Arc::clone(&sub.entry)).collect()
    }

    /// The earliest moment any listener wants a [`Listener::tick`].
    fn next_deadline(&self) -> Option<Instant> {
        self.entries()
            .iter()
            .filter(|entry| entry.live.load(Ordering::Acquire))
            .filter_map(|entry| entry.listener().deadline())
            .min()
    }
}

/// Runs `call` on the listener of `entry`. A listener that panics is reported and the others are served on.
fn guarded(entry: &Entry, call: impl FnOnce(&mut dyn Listener)) {
    let mut listener = entry.listener();
    if catch_unwind(AssertUnwindSafe(|| call(&mut **listener))).is_err() {
        log::error!("a file watcher's listener panicked; contained, the other watchers are still served");
    }
}

/// The error of an operation on a subscription that ended.
fn ended() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "the watcher has ended")
}

/// The error of a failed `inotify_add_watch`, with the limit named when that is the cause.
fn describe(errno: Errno) -> io::Error {
    if errno == Errno::NOSPC {
        io::Error::other("the limit of inotify watches (fs.inotify.max_user_watches) is reached")
    } else {
        io::Error::from(errno)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(10);
    /// Long enough that an event already on its way has arrived.
    const QUIET: Duration = Duration::from_millis(500);

    /// A listener that hands every notice to a channel.
    struct Forward(Sender<Notice>);

    impl Listener for Forward {
        fn notice(&mut self, notice: Notice, _now: Instant) {
            let _ = self.0.send(notice);
        }
    }

    fn subscribe() -> (Subscription, Receiver<Notice>) {
        let (sender, receiver) = mpsc::channel();
        let subscription = Subscription::new(|_| Forward(sender)).expect("a subscription");
        (subscription, receiver)
    }

    fn directory() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = fs::canonicalize(dir.path()).expect("the temp dir exists");
        (dir, path)
    }

    /// Every notice that comes, until `wait` has passed with none.
    fn changes(receiver: &Receiver<Notice>, wait: Duration) -> Vec<Notice> {
        let mut seen = Vec::new();
        while let Ok(notice) = receiver.recv_timeout(wait) {
            seen.push(notice);
        }
        seen
    }

    /// The number of threads of this process that are watcher threads.
    fn watcher_threads() -> usize {
        fs::read_dir("/proc/self/task")
            .expect("the thread list")
            .filter_map(Result::ok)
            .filter(|task| {
                fs::read_to_string(task.path().join("comm")).is_ok_and(|name| name.trim_end() == "gnoblin-watch")
            })
            .count()
    }

    #[test]
    fn an_entry_made_in_a_watched_directory_is_a_notice_with_its_path() {
        let (_dir, root) = directory();
        let (subscription, receiver) = subscribe();
        subscription.watch(&root, Scope::Entries).expect("watched");
        fs::write(root.join("a.txt"), "x").expect("a file");
        let seen = changes(&receiver, QUIET);
        assert!(seen.contains(&Notice::Changed(root.join("a.txt"))), "{seen:?}");
    }

    #[test]
    fn reading_a_file_or_listing_the_directory_is_no_notice() {
        let (_dir, root) = directory();
        fs::write(root.join("a.txt"), "x").expect("a file");
        let (subscription, receiver) = subscribe();
        subscription.watch(&root, Scope::Entries).expect("watched");
        fs::read(root.join("a.txt")).expect("read");
        fs::read_dir(&root).expect("listed").for_each(drop);
        assert_eq!(changes(&receiver, QUIET), Vec::new(), "opens and reads make no event");
        fs::write(root.join("a.txt"), "y").expect("written");
        assert!(!changes(&receiver, QUIET).is_empty(), "a write does");
    }

    #[test]
    fn many_subscriptions_are_one_thread_and_each_follows_its_own_directories() {
        let (_one, first) = directory();
        let (_two, second) = directory();
        let subscriptions: Vec<_> = (0..30)
            .map(|n| {
                let (subscription, receiver) = subscribe();
                let dir = if n % 2 == 0 { &first } else { &second };
                subscription.watch(dir, Scope::Entries).expect("watched");
                (subscription, receiver)
            })
            .collect();
        let deadline = Instant::now() + PATIENCE;
        while watcher_threads() > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(watcher_threads(), 1, "one watcher thread serves all of them");
        fs::write(first.join("a.txt"), "x").expect("a file");
        for (n, (_, receiver)) in subscriptions.iter().enumerate() {
            let seen = changes(receiver, QUIET);
            assert_eq!(!seen.is_empty(), n % 2 == 0, "subscription {n} saw {seen:?}");
        }
    }

    #[test]
    fn a_dropped_subscription_is_not_called_again_and_the_others_are() {
        let (_dir, root) = directory();
        let (gone, gone_receiver) = subscribe();
        let (kept, kept_receiver) = subscribe();
        gone.watch(&root, Scope::Entries).expect("watched");
        kept.watch(&root, Scope::Entries).expect("watched");
        drop(gone);
        fs::write(root.join("a.txt"), "x").expect("a file");
        assert!(!changes(&kept_receiver, QUIET).is_empty());
        assert_eq!(changes(&gone_receiver, QUIET), Vec::new());
    }

    #[test]
    fn a_directory_made_again_at_a_watched_path_is_followed_by_watching_it_again() {
        let (_dir, root) = directory();
        let sub = root.join("sub");
        fs::create_dir(&sub).expect("a directory");
        let (subscription, receiver) = subscribe();
        subscription.watch(&sub, Scope::Entries).expect("watched");
        fs::remove_dir(&sub).expect("removed");
        let seen = changes(&receiver, QUIET);
        assert!(
            seen.contains(&Notice::Changed(sub.clone())),
            "its end is a notice: {seen:?}"
        );
        assert_eq!(
            subscription.directories(),
            Vec::<PathBuf>::new(),
            "the kernel dropped the watch"
        );
        fs::create_dir(&sub).expect("made again");
        subscription.watch(&sub, Scope::Entries).expect("watched again");
        fs::write(sub.join("a.txt"), "x").expect("a file");
        assert!(changes(&receiver, QUIET).contains(&Notice::Changed(sub.join("a.txt"))));
    }

    #[test]
    fn a_listener_that_asks_for_a_rescan_gets_one() {
        let (subscription, receiver) = subscribe();
        subscription.rescan();
        assert_eq!(receiver.recv_timeout(PATIENCE), Ok(Notice::Rescan));
    }

    #[test]
    fn a_listener_deadline_ticks_once_when_it_arrives() {
        struct Alarm(Sender<Instant>, Option<Instant>);
        impl Listener for Alarm {
            fn notice(&mut self, _notice: Notice, now: Instant) {
                self.1 = Some(now + Duration::from_millis(200));
            }
            fn deadline(&self) -> Option<Instant> {
                self.1
            }
            fn tick(&mut self, now: Instant) {
                self.1 = None;
                let _ = self.0.send(now);
            }
        }
        let (_dir, root) = directory();
        let (sender, receiver) = mpsc::channel();
        let subscription = Subscription::new(|_| Alarm(sender, None)).expect("a subscription");
        subscription.watch(&root, Scope::Entries).expect("watched");
        let began = Instant::now();
        fs::write(root.join("a.txt"), "x").expect("a file");
        let rang = receiver.recv_timeout(PATIENCE).expect("the deadline passes");
        assert!(rang.duration_since(began) >= Duration::from_millis(200));
        assert!(receiver.recv_timeout(QUIET).is_err(), "one deadline, one tick");
    }

    #[test]
    fn a_watch_on_something_that_is_not_there_is_an_error_that_names_it() {
        let (_dir, root) = directory();
        let (subscription, _receiver) = subscribe();
        let error = subscription
            .watch(&root.join("absent"), Scope::Entries)
            .expect_err("no such directory");
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    }

    #[test]
    fn a_directory_followed_for_itself_says_nothing_of_its_entries_but_its_move_and_end() {
        let (_dir, root) = directory();
        let way = root.join("way");
        fs::create_dir(&way).expect("a directory");
        let (subscription, receiver) = subscribe();
        subscription.watch(&way, Scope::Itself).expect("watched");
        fs::write(way.join("a.txt"), "x").expect("a file");
        fs::write(way.join("a.txt"), "y").expect("written");
        fs::set_permissions(way.join("a.txt"), std::os::unix::fs::PermissionsExt::from_mode(0o600)).expect("chmod");
        fs::remove_file(way.join("a.txt")).expect("removed");
        assert_eq!(changes(&receiver, QUIET), Vec::new(), "entries are not followed");
        fs::rename(&way, root.join("moved")).expect("moved");
        let seen = changes(&receiver, QUIET);
        assert!(seen.contains(&Notice::Changed(way)), "its move is a notice: {seen:?}");
    }

    #[test]
    fn followers_of_one_directory_each_get_what_they_follow() {
        let (_dir, root) = directory();
        let (entries, entries_receiver) = subscribe();
        let (itself, itself_receiver) = subscribe();
        entries.watch(&root, Scope::Entries).expect("watched");
        itself.watch(&root, Scope::Itself).expect("watched");
        fs::write(root.join("a.txt"), "x").expect("a file");
        assert!(!changes(&entries_receiver, QUIET).is_empty());
        assert_eq!(
            changes(&itself_receiver, QUIET),
            Vec::new(),
            "the kernel reports it; the follower is not told"
        );
        // The one that followed the entries goes: the other is still told of the end and the entries stay quiet.
        drop(entries);
        fs::write(root.join("b.txt"), "x").expect("a file");
        assert_eq!(changes(&itself_receiver, QUIET), Vec::new());
    }

    /// A listener that hands the first notice to a channel and then waits to be let go: the watcher thread stands still on it, and what
    /// the kernel gets meanwhile stays unread.
    struct Stall {
        sent: Sender<Notice>,
        release: Receiver<()>,
        stalled: bool,
    }

    impl Listener for Stall {
        fn notice(&mut self, notice: Notice, _now: Instant) {
            let _ = self.sent.send(notice);
            if !std::mem::replace(&mut self.stalled, true) {
                let _ = self.release.recv();
            }
        }
    }

    #[test]
    fn a_watcher_that_joins_a_directory_is_not_told_of_what_happened_before_it_did() {
        let (_dir, root) = directory();
        let (sent, first) = mpsc::channel();
        let (let_go, release) = mpsc::channel();
        let early = Subscription::new(|_| Stall {
            sent,
            release,
            stalled: false,
        })
        .expect("a subscription");
        early.watch(&root, Scope::Entries).expect("watched");
        fs::write(root.join("first.txt"), "x").expect("a file");
        first
            .recv_timeout(PATIENCE)
            .expect("the thread stands on the first notice");
        // The thread reads no more while it stands there: this is in the kernel's queue when the late watcher joins.
        fs::write(root.join("before.txt"), "x").expect("a file before the join");
        let (late, late_receiver) = subscribe();
        late.watch(&root, Scope::Entries).expect("watched");
        let_go.send(()).expect("the thread is let go");
        let before = Notice::Changed(root.join("before.txt"));
        let told_early = changes(&first, QUIET);
        assert!(
            told_early.contains(&before),
            "the watcher that was there is told: {told_early:?}"
        );
        let told_late = changes(&late_receiver, QUIET);
        assert!(
            !told_late.contains(&before),
            "the late watcher is told of what it did not see: {told_late:?}"
        );
        fs::write(root.join("after.txt"), "x").expect("a file after the join");
        assert!(changes(&late_receiver, QUIET).contains(&Notice::Changed(root.join("after.txt"))));
    }

    #[test]
    fn a_directory_changed_from_the_way_to_what_is_read_follows_its_entries() {
        let (_dir, root) = directory();
        let (subscription, receiver) = subscribe();
        subscription.watch(&root, Scope::Itself).expect("watched");
        fs::write(root.join("a.txt"), "x").expect("a file");
        assert_eq!(changes(&receiver, QUIET), Vec::new());
        subscription
            .watch(&root, Scope::Entries)
            .expect("watched for its entries");
        fs::write(root.join("a.txt"), "y").expect("written");
        assert!(!changes(&receiver, QUIET).is_empty());
        subscription.watch(&root, Scope::Itself).expect("narrowed");
        fs::write(root.join("a.txt"), "z").expect("written");
        assert_eq!(changes(&receiver, QUIET), Vec::new());
    }
}
