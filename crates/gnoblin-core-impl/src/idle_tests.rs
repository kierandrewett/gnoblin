//! How `dispatch` sleeps while nothing happens, and what wakes it. The plugin host thread turns `dispatch` with a timeout for the
//! whole session, so a quiet session must leave that thread asleep, and nothing that brings it work may wait for the end of a turn.
//!
//! The test's thread is the plugin thread. It is attached over a link that another thread writes to, as the compositor's thread
//! writes to the in-process link's mailbox: one with a descriptor that is readable while something waits (the in-process link's
//! eventfd), or one with none (an in-memory link). The host is process-wide, so these take the registry tests' lock.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinEvent, GnoblinProcessExit, GnoblinStr};
use gnoblin_testkit::compositor::FakeCompositor;
use gnoblin_tree_client::tree_mirror::{EventFields, LinkError, TreeEvent, TreeIncoming, TreeLink, TreeTx};
use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::time::Timespec;

use crate::guard::last_error;
use crate::host::{self, AttachMode, TreeLinkProvider};
use crate::tests::{Gen, api, serial};
use crate::{catalog, registry, session, wake};

const WINDOW: u64 = 40;

/// The timeout of the `dispatch` a test sleeps in while another thread or a timer has work for it. A sleep that does not know of
/// the work ends at its own timeout, so the work is handled that late and no sooner.
const SLEEP_MS: u32 = 10_000;

/// What the tests ask of how late any one wake may be: well before the sleep's timeout. How late a wake is on a busy machine is
/// the scheduler's (a thread that waits tens of milliseconds for a CPU has lost no wake); work the sleep did not know of is
/// `SLEEP_MS` late, so a bound at half of it tells the two apart at any load.
const WELL_BEFORE_THE_TIMEOUT: Duration = Duration::from_millis(SLEEP_MS as u64 / 2);

/// The compositor's end of the link: what another thread sends the plugin.
struct Wire {
    waiting: Mutex<Vec<TreeIncoming>>,
    closed: AtomicBool,
    /// Readable while something waits, and for good once the link is closed, as the in-process link's eventfd is. `None` for a
    /// link with no descriptor.
    ready: Option<OwnedFd>,
    /// How many times the plugin read the link: once a turn of `dispatch`.
    reads: AtomicUsize,
}

impl Wire {
    fn new(descriptor: bool) -> Arc<Self> {
        Arc::new(Self {
            waiting: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
            ready: descriptor
                .then(|| eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).expect("the link's eventfd")),
            reads: AtomicUsize::new(0),
        })
    }

    fn signal(&self) {
        if let Some(ready) = &self.ready {
            rustix::io::write(ready, &1_u64.to_ne_bytes()).expect("the link's descriptor takes a signal");
        }
    }

    /// Sends a press on `node`, as a frame of the compositor does.
    fn send_press(&self, node: u64) {
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(TreeIncoming::Event(TreeEvent {
                frame: 0,
                seq: 0,
                node,
                kind: "press".to_owned(),
                fields: EventFields::default(),
            }));
        self.signal();
    }

    /// Ends the link, as a compositor that stops closes the plugin's mailbox.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.signal();
    }
}

/// The plugin's end: the fake compositor answers the attach and the transactions, the wire brings what the other thread sent.
struct WireLink {
    comp: FakeCompositor,
    wire: Arc<Wire>,
}

impl TreeLink for WireLink {
    fn attach(&mut self, version: u64) -> Result<(), LinkError> {
        TreeLink::attach(&mut self.comp, version)?;
        self.wire.signal();
        Ok(())
    }

    fn transact(&mut self, tx: &TreeTx) -> Result<(), LinkError> {
        TreeLink::transact(&mut self.comp, tx)?;
        // The answer waits in the fake: the link is readable until the pump reads it.
        self.wire.signal();
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<TreeIncoming>, LinkError> {
        self.wire.reads.fetch_add(1, Ordering::SeqCst);
        let mut read = TreeLink::poll(&mut self.comp)?;
        let mut waiting = self.wire.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let closed = self.wire.closed.load(Ordering::SeqCst);
        if closed && waiting.is_empty() {
            return Err(LinkError("the compositor closed the link".to_owned()));
        }
        read.append(&mut waiting);
        // Cleared under the lock, as the mailbox does, so a send that follows signals again.
        if !closed && let Some(ready) = &self.wire.ready {
            let mut counter = [0_u8; 8];
            let _ = rustix::io::read(ready, &mut counter);
        }
        Ok(read)
    }

    fn wait_fd(&self) -> Option<BorrowedFd<'_>> {
        self.wire.ready.as_ref().map(AsFd::as_fd)
    }
}

struct Provider {
    comp: FakeCompositor,
    wire: Arc<Wire>,
}

impl TreeLinkProvider for Provider {
    fn open(&self, _mode: AttachMode) -> Result<Box<dyn TreeLink>, LinkError> {
        Ok(Box::new(WireLink {
            comp: self.comp.clone(),
            wire: Arc::clone(&self.wire),
        }))
    }
}

/// A plugin attached over a wire, with a window in the tree.
struct Rig {
    generation: Gen,
    wire: Arc<Wire>,
}

/// An active generation on a fresh session, attached over a link with a descriptor or with none.
fn rig(descriptor: bool) -> Rig {
    host::reset_session();
    attach(Gen::active(), descriptor)
}

/// Attaches `generation` over a new wire, and turns until nothing is left from the attach.
fn attach(generation: Gen, descriptor: bool) -> Rig {
    let comp = FakeCompositor::new();
    comp.add_window(WINDOW, "Terminal", "foot");
    let wire = Wire::new(descriptor);
    host::set_tree_link_provider(Box::new(Provider {
        comp,
        wire: Arc::clone(&wire),
    }));
    // SAFETY: `tree_attach` is a function of the core's table.
    assert_eq!(
        unsafe { (api().tree_attach)(generation.ctx, abi::ATTACH_HOLDER) },
        abi::E_OK,
        "{}",
        last_error()
    );
    assert_eq!(
        session::with(|session| session.link_fd().is_some()),
        descriptor,
        "the link has a descriptor exactly when the wire has one"
    );
    let rig = Rig { generation, wire };
    for _ in 0..3 {
        rig.dispatch(0);
    }
    rig
}

impl Rig {
    fn dispatch(&self, timeout_ms: u32) -> i32 {
        // SAFETY: `dispatch` is a function of the core's table.
        let n = unsafe { (api().dispatch)(self.generation.ctx, timeout_ms) };
        assert!(n >= 0, "dispatch failed with {n}: {}", last_error());
        n
    }

    /// Registers `on_event` for the presses on the window.
    fn listen_to_presses(&self, ran: &Ran) {
        let tree = catalog::class_id("tree").unwrap();
        let event = catalog::signal_id(tree, "event").unwrap();
        // SAFETY: `on_signal` is a function of the core's table; `ran` outlives the registration (the generation retires first).
        let reg = unsafe { (api().on_signal)(self.generation.ctx, WINDOW, tree, event, on_event, ran.user(), None) };
        assert_ne!(reg, 0, "{}", last_error());
    }
}

/// When each callback of a test ran.
#[derive(Default)]
struct Ran(Mutex<Vec<Instant>>);

impl Ran {
    fn user(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }

    fn now(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Instant::now());
    }

    fn times(&self) -> Vec<Instant> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

fn ran_of<'a>(user: *mut c_void) -> &'a Ran {
    // SAFETY: every test passes a pointer to a `Ran` that outlives what it registered or posted.
    unsafe { &*user.cast::<Ran>() }
}

unsafe extern "C" fn on_event(user: *mut c_void, _event: *const GnoblinEvent) -> i32 {
    ran_of(user).now();
    abi::E_OK
}

unsafe extern "C" fn on_post(user: *mut c_void) {
    ran_of(user).now();
}

unsafe extern "C" fn on_timer(user: *mut c_void) -> i32 {
    ran_of(user).now();
    abi::E_OK
}

unsafe extern "C" fn on_exit(user: *mut c_void, _exit: *const GnoblinProcessExit) -> i32 {
    ran_of(user).now();
    abi::E_OK
}

fn readable(fd: &OwnedFd, wait: Duration) -> bool {
    let mut fds = [PollFd::new(fd, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: i64::try_from(wait.as_secs()).unwrap(),
        tv_nsec: i64::from(wait.subsec_nanos()),
    };
    poll(&mut fds, Some(&timeout)).is_ok_and(|ready| ready > 0)
}

/// Sends `rounds` things to the plugin thread while it dispatches with a long timeout, each once the one before was handled, at
/// moments spread over its turn: a press over the link, and every other one a post from that thread when `posts`. Returns how long
/// each took from its send to its callback. A round that is not handled within [`WELL_BEFORE_THE_TIMEOUT`] ends the sending: its
/// wake was lost, and it is handled when the sleep ends, which the returned times show.
fn latencies(rig: &Rig, rounds: usize, posts: bool) -> Vec<Duration> {
    let ran = Arc::new(Ran::default());
    rig.listen_to_presses(&ran);
    let wire = Arc::clone(&rig.wire);
    let ctx = rig.generation.ctx;
    let seen = Arc::clone(&ran);
    let sender = thread::spawn(move || {
        let mut sent = Vec::with_capacity(rounds);
        for round in 0..rounds {
            // From right after the last callback (the plugin thread between two dispatches, or starting a turn) to well into
            // its sleep.
            let step = u64::try_from(round).unwrap() * 731 % 5000;
            thread::sleep(Duration::from_micros(step));
            sent.push(Instant::now());
            if posts && round % 2 == 1 {
                // SAFETY: `post` is a function of the core's table, callable from any thread; `seen` outlives the post.
                let rc = unsafe { (api().post)(ctx, on_post, Arc::as_ptr(&seen).cast_mut().cast(), None) };
                assert_eq!(rc, abi::E_OK);
            } else {
                wire.send_press(WINDOW);
            }
            let deadline = Instant::now() + WELL_BEFORE_THE_TIMEOUT;
            while seen.count() <= round && Instant::now() < deadline {
                thread::sleep(Duration::from_micros(100));
            }
            if seen.count() <= round {
                break;
            }
        }
        sent
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    while ran.count() < rounds && !sender.is_finished() && Instant::now() < deadline {
        rig.dispatch(SLEEP_MS);
    }
    let sent = sender.join().expect("the sender");
    let handled = ran.times();
    assert_eq!(
        handled.len(),
        sent.len(),
        "every press and post that was sent was handled"
    );
    sent.iter()
        .zip(&handled)
        .map(|(sent, handled)| handled.saturating_duration_since(*sent))
        .collect()
}

/// What a test of [`latencies`] asks: every press and post was sent and handled, and none waited for the sleep's timeout.
#[track_caller]
fn assert_none_lost(what: &str, rounds: usize, latencies: &[Duration]) {
    let mut sorted = latencies.to_vec();
    sorted.sort_unstable();
    let worst = sorted.last().copied().unwrap_or_default();
    let median = sorted.get(sorted.len() / 2).copied().unwrap_or_default();
    eprintln!("{what}: the median wake took {median:?}, the worst {worst:?}, of {rounds} sent");
    assert!(
        worst < WELL_BEFORE_THE_TIMEOUT,
        "{what}: a wake was lost: the worst took {worst:?} of a sleep of {SLEEP_MS} ms ({latencies:?})"
    );
    assert_eq!(
        latencies.len(),
        rounds,
        "{what}: only {} of {rounds} were sent and handled",
        latencies.len()
    );
}

#[test]
fn an_idle_plugin_thread_sleeps_through_its_turns_on_a_link_with_a_descriptor() {
    let _serial = serial();
    let rig = rig(true);
    let reads = || rig.wire.reads.load(Ordering::SeqCst);
    let before = reads();
    let started = Instant::now();
    let mut calls = 0;
    // The plugin host's own loop: `dispatch(100)` again and again.
    while started.elapsed() < Duration::from_secs(2) {
        assert_eq!(rig.dispatch(100), 0, "nothing is there to run");
        calls += 1;
    }
    // Each turn reads the link. A call's first turn follows the call; every further one follows a wake.
    let wakes = reads() - before - calls;
    eprintln!("{wakes} wakes in 2 s of {calls} calls of dispatch(100)");
    // One wake a call, at its timeout: about twenty in two seconds. Looking at the link every 4 ms woke about twenty-five times
    // a call.
    assert!(wakes < 30, "{wakes} wakes in 2 s of {calls} calls of dispatch(100)");
}

#[test]
fn a_press_or_a_post_that_arrives_while_the_plugin_thread_sleeps_is_handled_at_once() {
    let _serial = serial();
    let rig = rig(true);
    let latencies = latencies(&rig, 40, true);
    assert_none_lost("a press or a post", 40, &latencies);
}

#[test]
fn a_link_with_no_descriptor_is_still_read_while_the_plugin_thread_sleeps() {
    let _serial = serial();
    let rig = rig(false);
    let latencies = latencies(&rig, 20, false);
    assert_none_lost("a press on a link with no descriptor", 20, &latencies);
}

#[test]
fn a_timer_a_reloads_generation_made_while_staged_fires_on_time_while_the_thread_sleeps() {
    let _serial = serial();
    host::reset_session();
    let ran = Ran::default();
    let generation = Gen::staged();
    let added = Instant::now();
    // SAFETY: `timer_add` is a function of the core's table; `ran` outlives the registration.
    let reg = unsafe { (api().timer_add)(generation.ctx, 50, 0, on_timer, ran.user(), None) };
    assert_ne!(reg, 0, "{}", last_error());
    // The reload's generation takes over, then the host thread goes back to its turns.
    registry::activate(generation.ctx).unwrap();
    let rig = attach(generation, true);
    let deadline = Instant::now() + Duration::from_secs(30);
    while ran.count() == 0 && Instant::now() < deadline {
        rig.dispatch(SLEEP_MS);
    }
    let fired = ran
        .times()
        .first()
        .expect("the timer fired")
        .saturating_duration_since(added);
    assert!(
        (Duration::from_millis(50)..WELL_BEFORE_THE_TIMEOUT).contains(&fired),
        "a 50 ms timer fired after {fired:?}"
    );
}

/// The work a post from another thread does on the plugin thread: starts a 50 ms timer.
struct TimerPost {
    ctx: abi::GnoblinCtx,
    added: Mutex<Option<Instant>>,
    fired: Ran,
}

unsafe extern "C" fn start_timer(user: *mut c_void) {
    // SAFETY: the test passes a pointer to a `TimerPost` that outlives the post and the timer.
    let post = unsafe { &*user.cast::<TimerPost>() };
    // Read before the timer is added: a thread that is descheduled after the call would otherwise start its clock late and see the
    // timer fire before its 50 ms.
    let added = Instant::now();
    // SAFETY: `timer_add` is a function of the core's table, called here on the plugin thread; `fired` outlives the registration.
    let reg = unsafe { (api().timer_add)(post.ctx, 50, 0, on_timer, post.fired.user(), None) };
    assert_ne!(reg, 0, "{}", last_error());
    *post.added.lock().unwrap_or_else(PoisonError::into_inner) = Some(added);
}

#[test]
fn a_timer_a_post_from_another_thread_starts_fires_on_time_while_the_thread_sleeps() {
    let _serial = serial();
    let rig = rig(true);
    let post = Arc::new(TimerPost {
        ctx: rig.generation.ctx,
        added: Mutex::new(None),
        fired: Ran::default(),
    });
    let sent = Arc::clone(&post);
    let poster = thread::spawn(move || {
        // Timers are the plugin thread's: another thread is refused one, so it can only post the work that starts one.
        // SAFETY: `timer_add` is a function of the core's table; it refuses a caller that is not the plugin thread.
        let refused = unsafe { (api().timer_add)(sent.ctx, 50, 0, on_timer, sent.fired.user(), None) };
        assert_eq!(refused, 0, "a timer from another thread is refused");
        // Well into the plugin thread's sleep.
        thread::sleep(Duration::from_millis(30));
        // SAFETY: `post` is a function of the core's table, callable from any thread; the test holds the work past its timer.
        let rc = unsafe { (api().post)(sent.ctx, start_timer, Arc::as_ptr(&sent).cast_mut().cast(), None) };
        assert_eq!(rc, abi::E_OK);
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while post.fired.count() == 0 && Instant::now() < deadline {
        rig.dispatch(SLEEP_MS);
    }
    poster.join().expect("the poster");
    let added = post
        .added
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .expect("the post ran");
    let fired = post
        .fired
        .times()
        .first()
        .expect("the timer fired")
        .saturating_duration_since(added);
    eprintln!("a 50 ms timer fired {fired:?} after the post started it");
    assert!(
        (Duration::from_millis(50)..WELL_BEFORE_THE_TIMEOUT).contains(&fired),
        "a 50 ms timer fired {fired:?} after the post started it"
    );
}

#[test]
fn a_program_that_ends_while_the_plugin_thread_sleeps_is_reported_at_once() {
    let _serial = serial();
    let rig = rig(true);
    let ran = Ran::default();
    let words = [GnoblinStr::borrowed("sleep"), GnoblinStr::borrowed("0.3")];
    let started = Instant::now();
    // SAFETY: `spawn` is a function of the core's table; every pointer is a live local and `ran` outlives the registration.
    let rc = unsafe {
        (api().spawn)(
            rig.generation.ctx,
            words.as_ptr(),
            words.len(),
            core::ptr::null(),
            Some(on_exit),
            ran.user(),
            None,
            core::ptr::null_mut(),
        )
    };
    assert_eq!(rc, abi::E_OK, "{}", last_error());
    let deadline = Instant::now() + Duration::from_secs(5);
    while ran.count() == 0 && Instant::now() < deadline {
        rig.dispatch(SLEEP_MS);
    }
    let reported = ran
        .times()
        .first()
        .expect("the end was reported")
        .saturating_duration_since(started);
    // The program runs 300 ms and its waiter looks every 5 ms, so a sleep that is woken by its end reports it at once. One that is
    // not woken reports it at the sleep's timeout.
    let program = Duration::from_millis(300);
    assert!(
        (program..program + WELL_BEFORE_THE_TIMEOUT).contains(&reported),
        "a program of 300 ms was reported after {reported:?}, in a sleep of {SLEEP_MS} ms"
    );
}

#[test]
fn a_link_the_compositor_closes_ends_the_sleep_at_once_and_leaves_the_wake_set() {
    let _serial = serial();
    let rig = rig(true);
    let wire = Arc::clone(&rig.wire);
    let closer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        let closed = Instant::now();
        wire.close();
        closed
    });
    // SAFETY: `dispatch` is a function of the core's table.
    let rc = unsafe { (api().dispatch)(rig.generation.ctx, SLEEP_MS) };
    let returned = Instant::now();
    let closed = closer.join().expect("the closer");
    assert_eq!(rc, abi::E_ERR, "the closed link is the plugin's error");
    let took = returned.saturating_duration_since(closed);
    assert!(
        took < WELL_BEFORE_THE_TIMEOUT,
        "dispatch noticed the close {took:?} after it, in a sleep of {SLEEP_MS} ms"
    );
    assert!(
        !session::with(|session| session.attached()),
        "the tree is dropped with its link"
    );
    // The closed link is readable for good: out of the set, it wakes neither the core's sleep nor a plugin's poll.
    let set = wake::get().expect("the wake set").duplicate().expect("a duplicate");
    assert!(!readable(&set, Duration::from_millis(50)), "the set is quiet");
}

/// Dispatches on `ctx` with a long timeout, as the plugin host's loop does with nothing due, while another thread runs `wake_it` after
/// 50 ms. Returns how long after that the dispatch returned, and what it returned.
fn returned_after(ctx: GnoblinCtx, wake_it: impl FnOnce() + Send + 'static) -> (Duration, i32) {
    wake::host_loop(true);
    let woken = Arc::new(Mutex::new(None::<Instant>));
    let seen = Arc::clone(&woken);
    let waker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        *seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        wake_it();
    });
    // SAFETY: `dispatch` is a function of the core's table.
    let n = unsafe { (api().dispatch)(ctx, SLEEP_MS) };
    let returned = Instant::now();
    waker.join().expect("the waker");
    wake::take_poke();
    wake::host_loop(false);
    let at = woken
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .expect("the waker ran");
    (returned.saturating_duration_since(at), n)
}

#[test]
fn a_poke_ends_a_sleeping_dispatch_at_once_whatever_the_link_is() {
    let _serial = serial();
    for (what, descriptor) in [
        ("a link with a descriptor", Some(true)),
        ("a link with none", Some(false)),
        ("no link", None),
    ] {
        let generation = match descriptor {
            Some(descriptor) => rig(descriptor).generation,
            None => {
                host::reset_session();
                Gen::active()
            }
        };
        let (late, n) = returned_after(generation.ctx, wake::poke);
        assert_eq!(n, 0, "{what}: nothing ran");
        assert!(
            late < WELL_BEFORE_THE_TIMEOUT,
            "{what}: the poke ended the sleep {late:?} late, in a sleep of {SLEEP_MS} ms"
        );
    }
}

#[test]
fn a_request_to_reload_wakes_a_sleeping_host_and_waits_for_no_turn() {
    let _serial = serial();
    let rig = rig(true);
    let (late, n) = returned_after(rig.generation.ctx, || {
        host::plugin_controller(4242).request(host::ReloadTrigger::Plugin);
    });
    assert_eq!(n, 0, "nothing ran");
    assert!(
        late < WELL_BEFORE_THE_TIMEOUT,
        "dispatch returned {late:?} after the request, in a sleep of {SLEEP_MS} ms that did not know of it"
    );
    assert!(
        host::plugin_controller(4242).take_request().is_some(),
        "the request is waiting"
    );
}

#[test]
fn a_poke_made_while_no_host_loop_runs_leaves_no_trace() {
    let _serial = serial();
    wake::host_loop(false);
    wake::poke();
    assert!(!wake::poked(), "a stale poke would cut every later sleep short");
}
