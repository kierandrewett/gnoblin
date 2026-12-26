//! Canary tests of the generation host: the lifetime guarantees a plugin relies on, proven with closures standing in for a
//! plugin's callbacks (the dlopen-level proofs are `gnoblin-core-impl`'s `tests/scenarios.rs`).
//!
//! Each test is named for the failure it would catch:
//!
//! - a callback of a retired generation is never run again (the stale-callback canary);
//! - a release (`drop_user`) runs exactly once, by whichever path removes the registration;
//! - a failed `init` leaves the running generation serving and no trace of the failed one;
//! - an abandoned stage leaves no registration behind and runs no hook;
//! - a panic in a callback is contained and the next event is still delivered;
//! - a replaying listener of a staged generation is told, once it activates, of the one enter it missed, and of no press,
//!   motion or other event, and of nothing when the enter was left again.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use gnoblin_plugin_host::generation::{
    CallbackOutcome, Crossing, CtxError, GenerationHost, GenerationId, GenerationInfo, GenerationState, Listener,
    Release, RemoveError, Work,
};
use gnoblin_plugin_host::guard::PANICS;

/// An event with a number, enough to tell deliveries apart.
type Event = u32;

fn host() -> GenerationHost<Event> {
    GenerationHost::new()
}

fn generation(host: &GenerationHost<Event>, name: &str) -> GenerationId {
    host.new_generation(GenerationInfo {
        module_path: name.to_owned(),
        ..GenerationInfo::default()
    })
}

fn active(host: &GenerationHost<Event>, name: &str) -> GenerationId {
    let id = generation(host, name);
    host.activate(id).expect("a staged generation activates");
    id
}

/// What a registration's callback and release did.
#[derive(Clone, Default)]
struct Probe {
    calls: Arc<AtomicUsize>,
    releases: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Event>>>,
}

impl Probe {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }

    fn listener(&self) -> Listener<Event> {
        let calls = Arc::clone(&self.calls);
        let seen = Arc::clone(&self.seen);
        Listener {
            matches: Box::new(|_| true),
            call: Arc::new(move |event| {
                calls.fetch_add(1, Ordering::SeqCst);
                seen.lock().unwrap().push(*event);
                CallbackOutcome::Handled
            }),
        }
    }

    fn release(&self) -> Option<Release> {
        let releases = Arc::clone(&self.releases);
        Some(Box::new(move || {
            releases.fetch_add(1, Ordering::SeqCst);
        }))
    }

    fn hook(&self) -> Work {
        let calls = Arc::clone(&self.calls);
        Box::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
        })
    }
}

fn listen(host: &GenerationHost<Event>, owner: GenerationId, probe: &Probe) -> u64 {
    host.register_listener(owner, probe.listener(), probe.release())
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"))
}

#[test]
fn a_callback_of_a_retired_generation_is_never_run_again() {
    let host = host();
    let old = active(&host, "old");
    let probe = Probe::default();
    listen(&host, old, &probe);

    host.publish(1);
    assert_eq!(host.dispatch(old, 0), Ok(1));
    assert_eq!(probe.calls(), 1);

    assert_eq!(host.finish_retire(old), 1);
    // Five events more: the retired generation's callback must not see any, and its dispatch is refused.
    for event in 2..7 {
        host.publish(event);
    }
    assert_eq!(host.dispatch(old, 0), Err(CtxError::Retired(old)));
    let new = active(&host, "new");
    let fresh = Probe::default();
    listen(&host, new, &fresh);
    host.publish(7);
    // The queue is the plugin's, not a generation's: what was published while nobody was active goes to the next active
    // generation, and only its callback is left to receive it.
    assert_eq!(
        host.dispatch(new, 0),
        Ok(6),
        "events 2 to 7, each to the new generation's one callback"
    );
    assert_eq!(*fresh.seen.lock().unwrap(), vec![2, 3, 4, 5, 6, 7]);
    assert_eq!(probe.calls(), 1, "no stale call into the retired generation");
    assert_eq!(*probe.seen.lock().unwrap(), vec![1]);
    assert_eq!(probe.releases(), 1, "its release ran when it retired");
    assert!(host.stats().stale_calls >= 1, "the refused dispatch is counted");
}

#[test]
fn a_retired_generation_cannot_register_and_its_release_is_handed_back_unrun() {
    let host = host();
    let old = active(&host, "old");
    host.finish_retire(old);
    let probe = Probe::default();
    let refused = host.register_listener(old, probe.listener(), probe.release());
    let (error, release) = refused.expect_err("a retired generation registers nothing");
    assert_eq!(error, CtxError::Retired(old));
    assert!(release.is_some(), "the caller still owns what it offered");
    assert_eq!(
        probe.releases(),
        0,
        "a registration that was not adopted is not released"
    );
    assert_eq!(host.live_registrations(), 0);
    assert_eq!(error.code(), gnoblin_core_abi::E_RETIRED);
    assert!(
        error.message("on_signal").contains("has been retired"),
        "{}",
        error.message("on_signal")
    );
}

#[test]
fn a_release_runs_exactly_once_on_every_path_that_removes_a_registration() {
    let host = host();
    let owner = active(&host, "plugin");

    // Removed explicitly, then removed again.
    let explicit = Probe::default();
    let id = listen(&host, owner, &explicit);
    assert_eq!(host.remove(id), Ok(()));
    assert_eq!(host.remove(id), Err(RemoveError::Gone));
    assert_eq!(explicit.releases(), 1);

    // Removed by the retirement of its generation, and retirement repeated.
    let by_retire = Probe::default();
    listen(&host, owner, &by_retire);
    let hook = Probe::default();
    host.register_shutdown(owner, hook.hook(), hook.release())
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    host.run_shutdown_hooks(owner);
    host.run_shutdown_hooks(owner);
    assert_eq!(hook.calls(), 1, "a shutdown hook runs once");
    assert_eq!(hook.releases(), 1, "and its release runs once, after it");
    assert_eq!(host.finish_retire(owner), 1);
    assert_eq!(host.finish_retire(owner), 0, "retiring twice does nothing");
    assert_eq!(by_retire.releases(), 1);
    assert_eq!(explicit.releases(), 1);
}

#[test]
fn a_callback_that_removes_itself_has_its_release_deferred_until_it_returns() {
    let host = Arc::new(host());
    let owner = active(&host, "plugin");
    let releases = Arc::new(AtomicUsize::new(0));
    let inside = Arc::new(AtomicUsize::new(usize::MAX));
    let id = Arc::new(Mutex::new(0_u64));
    let call = {
        let host = Arc::clone(&host);
        let releases = Arc::clone(&releases);
        let inside = Arc::clone(&inside);
        let id = Arc::clone(&id);
        Arc::new(move |_: &Event| {
            host.remove(*id.lock().unwrap())
                .expect("a callback removes its own registration");
            inside.store(releases.load(Ordering::SeqCst), Ordering::SeqCst);
            CallbackOutcome::Handled
        })
    };
    let release: Release = {
        let releases = Arc::clone(&releases);
        Box::new(move || {
            releases.fetch_add(1, Ordering::SeqCst);
        })
    };
    let registered = host
        .register_listener(
            owner,
            Listener {
                matches: Box::new(|_| true),
                call,
            },
            Some(release),
        )
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    *id.lock().unwrap() = registered;
    host.publish(1);
    host.publish(2);
    assert_eq!(host.dispatch(owner, 0), Ok(1), "removed before the second event");
    assert_eq!(
        inside.load(Ordering::SeqCst),
        0,
        "not released while its callback was running"
    );
    assert_eq!(
        releases.load(Ordering::SeqCst),
        1,
        "released once the callback returned"
    );
    assert_eq!(host.live_registrations(), 0);
}

#[test]
fn a_failed_init_keeps_the_old_generation_and_leaves_no_trace_of_the_new_one() {
    let host = host();
    let old = active(&host, "old");
    let serving = Probe::default();
    listen(&host, old, &serving);

    // The new generation initialises: it registers, then init fails, and the loader retires the half-made generation.
    let new = generation(&host, "new");
    let half = Probe::default();
    listen(&host, new, &half);
    let hook = Probe::default();
    host.register_shutdown(new, hook.hook(), hook.release())
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    assert_eq!(
        host.finish_retire(new),
        2,
        "both registrations of the failed init are removed"
    );

    assert_eq!(half.releases(), 1);
    assert_eq!(hook.releases(), 1);
    assert_eq!(hook.calls(), 0, "no hook of a generation that never ran");
    assert_eq!(host.state_of(new), Some(GenerationState::Retired));
    assert_eq!(host.state_of(old), Some(GenerationState::Active));
    assert_eq!(host.registrations_of(new), 0);

    host.publish(1);
    assert_eq!(host.dispatch(old, 0), Ok(1), "the old generation serves on");
    assert_eq!(serving.calls(), 1);
    assert_eq!(half.calls(), 0);
    assert_eq!(serving.releases(), 0, "nothing of the old generation was touched");
}

#[test]
fn an_abandoned_stage_leaves_no_registration_and_runs_no_callback() {
    let host = host();
    let old = active(&host, "old");
    let serving = Probe::default();
    listen(&host, old, &serving);
    let baseline = host.live_registrations();

    let staged = generation(&host, "staged");
    let listener = Probe::default();
    let hook = Probe::default();
    let post = Probe::default();
    listen(&host, staged, &listener);
    host.register_shutdown(staged, hook.hook(), hook.release())
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    let ran = Arc::clone(&post.calls);
    let discarded = Arc::clone(&post.releases);
    host.post(
        staged,
        Box::new(move || {
            ran.fetch_add(1, Ordering::SeqCst);
        }),
        Box::new(move || {
            discarded.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .unwrap_or_else(|(error, ..)| panic!("posts: {error:?}"));
    assert_eq!(host.registrations_of(staged), 2);
    assert_eq!(host.posts_of(staged), 1);

    // A staged generation receives nothing while the old one serves.
    host.publish(1);
    assert_eq!(host.dispatch(old, 0), Ok(1));
    assert_eq!(listener.calls(), 0, "staged registrations are inactive");

    // The stage is abandoned.
    host.finish_retire(staged);
    assert_eq!(host.live_registrations(), baseline, "no registration is left");
    assert_eq!(host.posts_of(staged), 0, "no post is left");
    assert_eq!(listener.releases(), 1);
    assert_eq!(hook.calls(), 0, "an abandoned generation runs no shutdown hook");
    assert_eq!(hook.releases(), 1);
    assert_eq!(post.calls(), 0, "a queued post never runs");
    assert_eq!(post.releases(), 1, "and is discarded exactly once");

    host.publish(2);
    assert_eq!(host.dispatch(old, 0), Ok(1));
    assert_eq!(listener.calls(), 0);
    assert_eq!(serving.calls(), 2);
}

#[test]
fn a_panic_in_a_callback_is_contained_and_the_next_event_is_still_delivered() {
    let host = host();
    let owner = active(&host, "plugin");
    let after = Probe::default();
    let panicking = Probe::default();
    let flag = Arc::clone(&panicking.calls);
    host.register_listener(
        owner,
        Listener {
            matches: Box::new(|event: &Event| *event == 1),
            call: Arc::new(move |_| {
                flag.fetch_add(1, Ordering::SeqCst);
                panic!("a plugin callback panics");
            }),
        },
        panicking.release(),
    )
    .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    listen(&host, owner, &after);

    let before = PANICS.load(Ordering::SeqCst);
    host.publish(1);
    host.publish(2);
    let called = host.dispatch(owner, 0).expect("the dispatch survives the panic");
    assert_eq!(called, 3, "the panicking callback and both of the other's");
    assert_eq!(panicking.calls(), 1);
    assert_eq!(
        *after.seen.lock().unwrap(),
        vec![1, 2],
        "later registrations and later events still arrive"
    );
    assert!(PANICS.load(Ordering::SeqCst) > before, "the panic is counted");

    // A callback that reports its own panic (a trampoline that caught it) is counted too.
    let reporting = Probe::default();
    host.register_listener(
        owner,
        Listener {
            matches: Box::new(|event: &Event| *event == 3),
            call: Arc::new(|_| CallbackOutcome::Panicked),
        },
        reporting.release(),
    )
    .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    let before = PANICS.load(Ordering::SeqCst);
    host.publish(3);
    host.dispatch(owner, 0).expect("dispatches");
    assert!(PANICS.load(Ordering::SeqCst) > before);
}

#[test]
fn a_panic_in_a_release_or_a_hook_does_not_stop_the_retirement() {
    let host = host();
    let owner = active(&host, "plugin");
    let after = Probe::default();
    host.register_listener(
        owner,
        Listener {
            matches: Box::new(|_| true),
            call: Arc::new(|_| CallbackOutcome::Handled),
        },
        Some(Box::new(|| panic!("a drop_user panics"))),
    )
    .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    host.register_shutdown(owner, Box::new(|| panic!("a hook panics")), None)
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    listen(&host, owner, &after);
    host.run_shutdown_hooks(owner);
    assert_eq!(host.finish_retire(owner), 2);
    assert_eq!(
        after.releases(),
        1,
        "the registrations behind the panicking one are still released"
    );
}

#[test]
fn a_registration_of_a_staged_generation_receives_nothing_until_it_activates() {
    let host = host();
    let staged = generation(&host, "staged");
    let probe = Probe::default();
    listen(&host, staged, &probe);
    host.publish(1);
    assert_eq!(host.dispatch(staged, 0), Ok(0));
    assert_eq!(probe.calls(), 0);
    host.activate(staged).expect("activates");
    assert!(host.activate(staged).is_err(), "only a staged generation activates");
    assert_eq!(
        host.dispatch(staged, 0),
        Ok(1),
        "the event that waited is delivered once active"
    );
}

// Events of a pointer over a node, by their last digit: what a replaying listener tells apart.
const ENTER: Event = 1;
const LEAVE: Event = 2;
const PRESS: Event = 3;
const MOTION: Event = 4;
/// A second enter, numbered apart from the first.
const ENTER_AGAIN: Event = 11;

fn crossing(event: &Event) -> Option<Crossing> {
    match event % 10 {
        ENTER => Some(Crossing::Enter),
        LEAVE => Some(Crossing::Leave),
        _ => None,
    }
}

/// A listener of every event that is told, once its staged generation activates, whether the pointer is over its node.
fn replaying(host: &GenerationHost<Event>, owner: GenerationId, probe: &Probe) -> u64 {
    host.register_replaying_listener(owner, probe.listener(), Box::new(crossing), probe.release())
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"))
}

#[test]
fn a_replaying_listener_of_a_staged_generation_is_told_of_the_enter_it_missed_once_it_activates() {
    let host = host();
    let old = active(&host, "old");
    let new = generation(&host, "new");
    let pointer = Probe::default();
    let plain = Probe::default();
    replaying(&host, new, &pointer);
    listen(&host, new, &plain);

    for event in [ENTER, MOTION, MOTION + 10] {
        host.publish(event);
    }
    assert_eq!(
        host.dispatch(old, 0),
        Ok(0),
        "the serving generation has no listener: nothing runs"
    );
    assert_eq!(host.queued_events(), 0, "the events left the queue");
    assert_eq!(pointer.calls(), 0, "a staged generation still runs nothing");
    assert!(!host.has_work(old), "the enter waits for the generation it belongs to");

    host.activate(new).expect("activates");
    assert!(
        host.has_work(old),
        "an activated generation with an enter held has work"
    );
    assert!(host.has_work(new));
    assert_eq!(
        host.dispatch(new, 0),
        Ok(1),
        "the enter alone: the motions are not replayed"
    );
    assert_eq!(*pointer.seen.lock().unwrap(), vec![ENTER]);
    assert_eq!(
        plain.calls(),
        0,
        "a listener that does not replay hears nothing of what came before"
    );
    assert!(!host.has_work(new), "the enter is delivered once");
    assert_eq!(host.dispatch(new, 0), Ok(0));

    host.publish(MOTION);
    assert_eq!(host.dispatch(new, 0), Ok(2));
    assert_eq!(
        *pointer.seen.lock().unwrap(),
        vec![ENTER, MOTION],
        "later events follow the enter"
    );
    assert_eq!(*plain.seen.lock().unwrap(), vec![MOTION]);
}

#[test]
fn a_press_or_other_event_that_came_while_staged_is_never_delivered_after_activation() {
    let host = host();
    let old = active(&host, "old");
    let new = generation(&host, "new");
    let pointer = Probe::default();
    replaying(&host, new, &pointer);

    // The pointer was never in: presses and motion have no crossing to be told of.
    for event in [PRESS, MOTION, PRESS + 10] {
        host.publish(event);
    }
    assert_eq!(host.dispatch(old, 0), Ok(0));
    host.activate(new).expect("activates");
    assert!(!host.has_work(new), "nothing is held");
    assert_eq!(host.dispatch(new, 0), Ok(0));
    assert_eq!(pointer.calls(), 0);
    host.finish_retire(new);

    // The pointer went in, pressed and left again while staged: neither the press nor the crossings are heard.
    let later = generation(&host, "later");
    let again = Probe::default();
    replaying(&host, later, &again);
    for event in [ENTER, PRESS, LEAVE] {
        host.publish(event);
    }
    assert_eq!(host.dispatch(old, 0), Ok(0));
    host.activate(later).expect("activates");
    assert_eq!(host.dispatch(later, 0), Ok(0));
    assert_eq!(again.calls(), 0);
    host.finish_retire(later);

    // The pointer went in and pressed, and is still in: it is told of the enter, not of the press.
    let last = generation(&host, "last");
    let held = Probe::default();
    replaying(&host, last, &held);
    for event in [ENTER, PRESS] {
        host.publish(event);
    }
    assert_eq!(host.dispatch(old, 0), Ok(0));
    host.activate(last).expect("activates");
    assert_eq!(host.dispatch(last, 0), Ok(1));
    assert_eq!(*held.seen.lock().unwrap(), vec![ENTER]);
}

#[test]
fn an_enter_followed_by_a_leave_before_activation_leaves_no_stale_hover() {
    let host = host();
    let old = active(&host, "old");
    let new = generation(&host, "new");
    let pointer = Probe::default();
    replaying(&host, new, &pointer);

    host.publish(ENTER);
    host.publish(LEAVE);
    assert_eq!(host.dispatch(old, 0), Ok(0));
    host.activate(new).expect("activates");
    assert!(!host.has_work(new), "an enter that was left again cancels out");
    assert_eq!(host.dispatch(new, 0), Ok(0));
    assert_eq!(pointer.calls(), 0, "neither the enter nor the leave is replayed");
    host.finish_retire(new);

    // Only where the pointer is at activation counts: in, out and in again is one enter, the last.
    let other = generation(&host, "other");
    let current = Probe::default();
    replaying(&host, other, &current);
    for event in [ENTER, LEAVE, ENTER_AGAIN] {
        host.publish(event);
    }
    assert_eq!(host.dispatch(old, 0), Ok(0));
    host.activate(other).expect("activates");
    assert_eq!(host.dispatch(other, 0), Ok(1));
    assert_eq!(*current.seen.lock().unwrap(), vec![ENTER_AGAIN]);

    // A leave after activation is an ordinary event.
    host.publish(LEAVE);
    assert_eq!(host.dispatch(other, 0), Ok(1));
    assert_eq!(*current.seen.lock().unwrap(), vec![ENTER_AGAIN, LEAVE]);
}

#[test]
fn what_a_replaying_listener_held_is_dropped_when_its_generation_retires_unactivated() {
    let host = host();
    let old = active(&host, "old");
    let abandoned = generation(&host, "abandoned");
    let probe = Probe::default();
    replaying(&host, abandoned, &probe);
    host.publish(ENTER);
    assert_eq!(host.dispatch(old, 0), Ok(0));

    assert_eq!(host.finish_retire(abandoned), 1);
    assert_eq!(probe.releases(), 1);
    assert_eq!(
        probe.calls(),
        0,
        "an abandoned stage hears nothing, the held enter included"
    );
    assert!(!host.has_work(old));

    let next = active(&host, "next");
    let fresh = Probe::default();
    replaying(&host, next, &fresh);
    assert_eq!(
        host.dispatch(next, 0),
        Ok(0),
        "what was held for the abandoned generation does not reach its successor"
    );
    assert_eq!(probe.calls() + fresh.calls(), 0);
}

#[test]
fn a_removed_replaying_listener_and_discarded_events_leave_nothing_to_replay() {
    let host = host();
    let old = active(&host, "old");
    let new = generation(&host, "new");
    let removed = Probe::default();
    let kept = Probe::default();
    let id = replaying(&host, new, &removed);
    replaying(&host, new, &kept);
    host.publish(ENTER);
    assert_eq!(host.dispatch(old, 0), Ok(0));

    host.remove(id).expect("removes");
    assert_eq!(removed.releases(), 1);
    host.activate(new).expect("activates");
    assert_eq!(
        host.dispatch(new, 0),
        Ok(1),
        "only the registration that is left replays"
    );
    assert_eq!((removed.calls(), kept.calls()), (0, 1));

    let later = generation(&host, "later");
    let probe = Probe::default();
    replaying(&host, later, &probe);
    host.publish(ENTER_AGAIN);
    assert_eq!(
        host.dispatch(old, 0),
        Ok(1),
        "the activated generation's listener hears the enter live; `later` holds it"
    );
    assert_eq!(host.discard_events(), 1, "the one held enter is dropped with the queue");
    host.activate(later).expect("activates");
    assert_eq!(host.dispatch(later, 0), Ok(0));
    assert_eq!(probe.calls(), 0);
}

#[test]
fn a_generation_a_callback_activates_mid_batch_hears_the_held_enter_before_the_rest_in_order() {
    let host = Arc::new(host());
    let old = active(&host, "old");
    let new = generation(&host, "new");
    let probe = Probe::default();
    replaying(&host, new, &probe);
    // The enter is drained while `new` is staged; the callback it reaches activates `new` before the next event is delivered.
    let trigger = {
        let host = Arc::clone(&host);
        Listener {
            matches: Box::new(|event: &Event| *event == ENTER),
            call: Arc::new(move |_| {
                host.activate(new).expect("activates");
                CallbackOutcome::Handled
            }),
        }
    };
    host.register_listener(old, trigger, None)
        .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
    for event in [ENTER, MOTION, PRESS] {
        host.publish(event);
    }

    assert_eq!(
        host.dispatch(old, 0),
        Ok(4),
        "the trigger's call, the held enter, then the motion and the press live"
    );
    assert_eq!(
        *probe.seen.lock().unwrap(),
        vec![ENTER, MOTION, PRESS],
        "each once, in order, none twice"
    );
    assert_eq!(host.dispatch(old, 0), Ok(0));
}

#[test]
fn activating_a_generation_wakes_a_dispatch_that_waits_for_its_held_enter() {
    let host = Arc::new(host());
    let old = active(&host, "old");
    let new = generation(&host, "new");
    let probe = Probe::default();
    replaying(&host, new, &probe);
    host.publish(ENTER);
    assert_eq!(host.dispatch(old, 0), Ok(0));

    // The delay only gives the dispatch below time to start waiting; the test holds either way, but this order is what it proves.
    let activator = {
        let host = Arc::clone(&host);
        thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(50));
            host.activate(new).expect("activates");
        })
    };
    assert_eq!(
        host.dispatch(old, 10_000),
        Ok(1),
        "woken by the activation, not by the deadline"
    );
    activator.join().expect("the activator finishes");
    assert_eq!(*probe.seen.lock().unwrap(), vec![ENTER]);
}

#[test]
fn plugin_thread_calls_are_refused_on_another_thread_and_posted_work_runs_on_the_plugin_thread() {
    let host = Arc::new(host());
    let owner = active(&host, "plugin");
    let plugin_thread = thread::current().id();
    let ran_on = Arc::new(Mutex::new(None));

    let other = {
        let host = Arc::clone(&host);
        let ran_on = Arc::clone(&ran_on);
        thread::spawn(move || {
            let dispatch = host.dispatch(owner, 0);
            let register = host
                .register_listener(
                    owner,
                    Listener {
                        matches: Box::new(|_| true),
                        call: Arc::new(|_| CallbackOutcome::Handled),
                    },
                    None,
                )
                .err()
                .map(|(error, _)| error);
            let post = host.post(
                owner,
                Box::new(move || {
                    *ran_on.lock().unwrap() = Some(thread::current().id());
                }),
                Box::new(|| {}),
            );
            (dispatch, register, post.is_ok())
        })
        .join()
        .expect("the other thread finishes")
    };
    assert_eq!(
        other,
        (
            Err(CtxError::WrongThread(owner)),
            Some(CtxError::WrongThread(owner)),
            true
        )
    );
    assert_eq!(host.dispatch(owner, 100), Ok(1));
    assert_eq!(*ran_on.lock().unwrap(), Some(plugin_thread));
}

#[test]
fn the_mailbox_drops_the_oldest_event_when_nobody_dispatches() {
    let host = host();
    let owner = active(&host, "plugin");
    let probe = Probe::default();
    listen(&host, owner, &probe);
    let cap = gnoblin_plugin_host::generation::MAILBOX_CAP;
    for event in 0..(cap + 3) {
        host.publish(u32::try_from(event).expect("fits"));
    }
    assert_eq!(host.queued_events(), cap);
    assert_eq!(host.dispatch(owner, 0), Ok(cap));
    assert_eq!(
        probe.seen.lock().unwrap().first(),
        Some(&3),
        "the three oldest were dropped"
    );
}

#[test]
fn a_context_that_was_never_issued_is_unknown_and_not_retired() {
    let host = host();
    assert_eq!(host.check(99, false), Err(CtxError::Unknown(99)));
    assert_eq!(host.state_of(99), None);
    assert_eq!(host.dispatch(99, 0), Err(CtxError::Unknown(99)));
    let id = generation(&host, "kept");
    assert_eq!(host.info(id).expect("a record").module_path, "kept");
    host.finish_retire(id);
    assert_eq!(
        host.info(id)
            .expect("the record of a retired generation is kept")
            .module_path,
        "kept"
    );
}

#[test]
fn what_a_generation_still_holds_counts_its_registrations_and_its_posts_without_deadlock() {
    let host = host();
    let owner = active(&host, "plugin");
    assert_eq!(host.held_by(owner), 0);
    listen(&host, owner, &Probe::default());
    host.post(owner, Box::new(|| {}), Box::new(|| {}))
        .unwrap_or_else(|(error, ..)| panic!("posts: {error:?}"));
    assert_eq!(host.held_by(owner), 2);
    host.finish_retire(owner);
    assert_eq!(
        host.held_by(owner),
        0,
        "a retired generation holds nothing, which is what lets it be unloaded"
    );
}
