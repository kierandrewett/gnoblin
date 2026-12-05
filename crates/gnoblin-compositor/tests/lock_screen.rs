//! The session lock against the real compositor: with no lock screen the cover is all there is and nothing typed reaches
//! anything; with one, the keys reach its entry and its own call unlocks.
//!
//! Nothing here is a fake but the password check, which is the scripted `FakeAuthenticator` the other lock tests use in
//! place of PAM (`accept("kieran", "hi")`). The session is [`Compositor::run`] on a headless backend; the lock is taken
//! through the tree (an observer's `lock` call, as the screensaver service does); the keys are injected on the seat path
//! of a real keyboard (`InputTap`); the lock's state is read back over a tree observer connection. The lock screen is a raw
//! tree connection that holds the tree, makes a buffer under the lock node with the seat's keyboard focus on it, writes the
//! lock node's `engaged` and sends what its entry heard to `authenticate`, as the bundled `lock-screen` plugin does.
//!
//! 1. No lock screen: the compositor draws none of its own. The right password typed at the session unlocks nothing,
//!    and the lock is not engaged.
//! 2. A lock screen hears every key on its entry, a wrong password keeps the session locked, and the right one unlocks.
//! 3. A lock screen that attaches while the session is locked takes the keys from then on and unlocks.
//! 4. A lock screen that dies while locked leaves the cover: its `engaged` goes with it, nothing typed unlocks, and the
//!    next lock screen that attaches unlocks.
//! 5. A client that stops reading stalls neither the session nor the lock: the dispatcher never waits for a socket. It
//!    drops a client that took nothing for five seconds, or that has more than 32 MiB waiting, and a client that reads
//!    late but inside the limit hears every change, in order (`ipc/outbox.rs` holds the unit tests of the outbox).

mod support;

use std::time::{Duration, Instant};

use gnoblin_proto::tree::op;
use support::Session;
use support::lock::{
    KEY_H, KEY_I, KEY_N, KEY_O, PASSWORD, Peer, attach, lock, start, the_right_password_unlocks_nothing,
    type_at_the_screen,
};

/// A lock screen as the bundled plugin makes one: attached as the holder, its entry under the lock node with the keyboard on
/// it, and the lock engaged.
fn lock_screen(session: &Session) -> Peer {
    let mut screen = attach(session, "holder");
    screen.hold_the_keyboard_on_a_screen();
    screen.engage(true);
    screen
}

/// Types `codes` at the screen, sends what it heard to the compositor and reads `observer` for `window`.
fn type_and_check(
    session: &Session,
    screen: &mut Peer,
    observer: &mut Peer,
    codes: &[u32],
    window: Duration,
) -> String {
    let entered = type_at_the_screen(session, screen, codes);
    screen.authenticate(&entered);
    observer.watch(window);
    entered
}

#[test]
fn with_no_lock_screen_the_cover_is_all_there_is_and_nothing_typed_unlocks() {
    let session = start();
    let mut observer = lock(&session);
    assert!(
        !lock_engaged(&session),
        "nobody draws a lock screen, yet the lock is engaged"
    );
    the_right_password_unlocks_nothing(&session, &mut observer, Duration::from_secs(4));
    assert!(
        !lock_engaged(&session),
        "nobody draws a lock screen, yet the lock is engaged"
    );
    session.stop().expect("the session stops cleanly");
}

#[test]
fn a_lock_screen_hears_the_keys_on_its_entry_and_only_the_right_password_unlocks() {
    let session = start();
    let mut screen = lock_screen(&session);
    let mut observer = lock(&session);
    let wrong = type_and_check(
        &session,
        &mut screen,
        &mut observer,
        &[KEY_N, KEY_O],
        Duration::from_millis(800),
    );
    assert_eq!(wrong, "no", "the screen's entry holds every key typed at it");
    assert_eq!(observer.state, "locked", "a wrong password never unlocks");
    let right = type_and_check(&session, &mut screen, &mut observer, &[KEY_H, KEY_I], Duration::ZERO);
    assert_eq!(right, PASSWORD);
    observer.wait_for_state("not-locked");
    session.stop().expect("the session stops cleanly");
}

#[test]
fn a_lock_screen_that_attaches_while_locked_takes_the_keys_and_unlocks() {
    let session = start();
    let mut observer = lock(&session);
    the_right_password_unlocks_nothing(&session, &mut observer, Duration::from_secs(1));
    let mut screen = lock_screen(&session);
    let entered = type_and_check(&session, &mut screen, &mut observer, &[KEY_H, KEY_I], Duration::ZERO);
    assert_eq!(entered, PASSWORD);
    observer.wait_for_state("not-locked");
    session.stop().expect("the session stops cleanly");
}

#[test]
fn a_lock_screen_that_dies_while_locked_leaves_the_cover_until_the_next_one_unlocks() {
    let session = start();
    let screen = lock_screen(&session);
    let mut observer = lock(&session);
    drop(screen);
    // Its hold went with it, and so did `engaged`: nobody holds the lock screen, and nothing typed unlocks.
    let deadline = Instant::now() + Duration::from_secs(10);
    while lock_engaged(&session) {
        assert!(Instant::now() < deadline, "the dead lock screen is still engaged");
        std::thread::sleep(Duration::from_millis(50));
    }
    the_right_password_unlocks_nothing(&session, &mut observer, Duration::from_secs(4));
    let mut next = lock_screen(&session);
    let entered = type_and_check(&session, &mut next, &mut observer, &[KEY_H, KEY_I], Duration::ZERO);
    assert_eq!(entered, PASSWORD);
    observer.wait_for_state("not-locked");
    session.stop().expect("the session stops cleanly");
}

/// Whether the lock node is `engaged`, read through a fresh observer.
fn lock_engaged(session: &Session) -> bool {
    attach(session, "observer").engaged
}

/// How long a client may take nothing of what the session holds for it before the session drops the connection
/// (`ipc/outbox.rs`, `STALL_LIMIT`).
const STALL_LIMIT: Duration = Duration::from_secs(5);

/// The longest one request may wait for its answer while a client that stopped reading is being fed. The dispatcher that
/// serves every connection, the lock's among them, must never wait for a client's socket, so this is a few turns of the
/// dispatcher's own tick (50 ms) and not the seconds a write to a full socket takes.
const STALL_BOUND: Duration = Duration::from_millis(1_500);

/// The longest a client that reads is given to hear everything the session kept for it. A client that takes something
/// is never dropped for [`STALL_LIMIT`], so this bounds only the test when a change really was lost.
const HEARING_LIMIT: Duration = Duration::from_secs(30);

/// A paint list of 60 long texts, a little under the 1 MiB a `content` may hold. The first text says which list it is,
/// so no two are equal and each is a change the compositor publishes to every observer.
fn large_paint_list(which: u16) -> Vec<u8> {
    use gnoblin_paint::{PaintList, PaintOp, Rgba8};
    let text = |first: String| PaintOp::Text {
        x: 0.0,
        y: 0.0,
        size: 13.0,
        colour: Rgba8::new(10, 20, 30, 255),
        font: "sans".to_owned(),
        text: first + &"x".repeat(16_000),
    };
    let mut ops = vec![text(format!("{which:05}"))];
    ops.extend((1..60).map(|_| text(String::new())));
    gnoblin_paint::encode(&PaintList { ops })
}

/// What feeding a canvas told: the slowest answer to one change, and the serial each change was applied at.
struct Fed {
    slowest: Duration,
    serials: Vec<u64>,
}

/// Changes the canvas `fed` `changes` times (960 KB each) through the holder, each answered before the next, as a plugin
/// that draws does, while the locker's own observer keeps reading: only a client that does not read may fill. `slow`,
/// when there is one, takes 64 KB of what is held for it after each change, so that it is never without progress.
fn feed(holder: &mut Peer, fed: u64, reading: &mut Peer, changes: u16, mut slow: Option<&mut Peer>) -> Fed {
    let mut told = Fed {
        slowest: Duration::ZERO,
        serials: Vec::new(),
    };
    for which in 0..changes {
        let asked = Instant::now();
        holder.apply(&[op::Properties {
            kind: "set".to_owned(),
            node: fed,
            key: "content".to_owned(),
            value_kind: "bytes".to_owned(),
            value_bytes: large_paint_list(which),
            ..Default::default()
        }]);
        told.slowest = told.slowest.max(asked.elapsed());
        told.serials.push(holder.serial);
        reading.watch(Duration::from_millis(20));
        if let Some(slow) = slow.as_deref_mut() {
            slow.wire.take(64 * 1024);
        }
    }
    told
}

/// A locked session with the locker's observer, a second observer that is about to stop reading, and the lock screen, which
/// holds the tree and has a canvas to feed.
fn session_with_a_client_to_stall() -> (Session, Peer, Peer, Peer, u64) {
    let session = start();
    let observer = lock(&session);
    // The second observer subscribes to every change, and the test never reads from it until it says so.
    let stalled = attach(&session, "observer");
    let mut holder = lock_screen(&session);
    let root = holder.root;
    let fed = holder.canvas_under(root);
    (session, observer, stalled, holder, fed)
}

/// The lock still answers: what the screen hears unlocks the session.
#[track_caller]
fn the_lock_still_answers(session: &Session, screen: &mut Peer, observer: &mut Peer) {
    let entered = type_and_check(session, screen, observer, &[KEY_H, KEY_I], Duration::ZERO);
    assert_eq!(entered, PASSWORD);
    observer.wait_for_state("not-locked");
}

#[test]
fn a_client_that_stopped_reading_stalls_neither_the_session_nor_the_lock_and_is_dropped_once_the_stall_limit_has_passed()
 {
    let (session, mut observer, mut stalled, mut holder, fed) = session_with_a_client_to_stall();
    let began = Instant::now();
    let told = feed(&mut holder, fed, &mut observer, 12, None);
    eprintln!(
        "a client that stopped reading: 12 changes of 960 KB in {:?}, the slowest answer {:?}",
        began.elapsed(),
        told.slowest
    );
    assert!(
        told.slowest <= STALL_BOUND,
        "a request waited {:?} for the compositor while a client that stopped reading was being fed",
        told.slowest
    );
    // The lock screen still takes the password: the session never stood still long enough to lose it.
    the_lock_still_answers(&session, &mut holder, &mut observer);
    // The client has taken nothing since the first changes. It is read last, because reading makes the room the session
    // waits for: once the limit has passed the session has dropped it, and what it reads is what its socket held and
    // then the end of the stream.
    let silent_until = began + STALL_LIMIT + Duration::from_millis(1_500);
    while Instant::now() < silent_until {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        stalled.wire.read_until_eof(Duration::from_secs(10)),
        "the session still held a client that took nothing for {:?}",
        began.elapsed()
    );
    session.stop().expect("the session stops cleanly");
}

#[test]
fn a_client_that_reads_but_too_little_is_dropped_once_more_than_the_session_holds_is_waiting_for_it() {
    let (session, mut observer, mut slow, mut holder, fed) = session_with_a_client_to_stall();
    let began = Instant::now();
    // 50 changes of 960 KB are 48 MB, more than the 32 MiB the session holds for one client. The client takes 64 KB with
    // each of them, so it is never without progress for the stall limit: if the session drops it, the size bound did.
    let told = feed(&mut holder, fed, &mut observer, 50, Some(&mut slow));
    eprintln!(
        "a client that reads too little: 50 changes of 960 KB in {:?}, the slowest answer {:?}",
        began.elapsed(),
        told.slowest
    );
    assert!(
        told.slowest <= STALL_BOUND,
        "a request waited {:?} for the compositor while a client that reads too little was being fed",
        told.slowest
    );
    assert!(
        slow.wire.read_until_eof(Duration::from_secs(5)),
        "the session still held a client with 48 MB queued for it and 3 MB taken, {:?} in",
        began.elapsed()
    );
    the_lock_still_answers(&session, &mut holder, &mut observer);
    session.stop().expect("the session stops cleanly");
}

#[test]
fn a_client_that_reads_late_but_inside_the_stall_limit_loses_nothing_and_hears_every_change_in_order() {
    let (session, mut observer, mut late, mut holder, fed) = session_with_a_client_to_stall();
    let feeding = Instant::now();
    let told = feed(&mut holder, fed, &mut observer, 10, None);
    assert!(
        told.slowest <= STALL_BOUND,
        "a request waited {:?} for the compositor while a client that reads late was being fed",
        told.slowest
    );
    // Two seconds of not reading is inside the limit: what the session keeps for it, it keeps in order. The client has
    // taken nothing since the first change, so the two seconds are counted from there and not from when the feeding ended:
    // feeding a loaded machine takes seconds, and a client that waited those and two more would be past the limit.
    std::thread::sleep((feeding + Duration::from_secs(2)).saturating_duration_since(Instant::now()));
    // What it kept is about 10 MB, and the session offers the socket more of it on each tick of its dispatcher, so how long
    // it takes to hand over depends on how busy the machine is. The client reads until the last change has come, and not
    // for a time that a loaded machine can overrun; a change the session lost never comes, and the loop below says which.
    let last = *told.serials.last().expect("the canvas was fed");
    late.watch_until(HEARING_LIMIT, |late| late.batches.contains(&last));
    assert!(
        late.batches.windows(2).all(|pair| pair[0] < pair[1]),
        "the changes arrived out of order: {:?}",
        late.batches
    );
    for serial in &told.serials {
        assert!(
            late.batches.contains(serial),
            "the change applied at serial {serial} never reached a client that read late: {:?}",
            late.batches
        );
    }
    session.stop().expect("the session stops cleanly");
}
