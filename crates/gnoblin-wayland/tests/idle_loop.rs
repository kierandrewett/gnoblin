//! An idle session sleeps: its loop turns for what time alone brings and for nothing else, and every request that
//! used to wait for the loop's idle timeout wakes it.
//!
//! The loop used to wake ten times a second whether or not anything had happened. It now sleeps until a source it watches
//! fires, and for no longer than the soonest work that only time brings ([`gnoblin_wayland`]'s `wake.rs`). These tests
//! run a real loop and count its turns ([`FrameStats::iterations`]).

use gnoblin_wayland_testkit::stock;

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessHandle};
use gnoblin_types::OutputId;
use gnoblin_wayland::{Config, ControlHandle, Server};

/// A session that runs on a thread of its own, with what a test reads of it.
struct Running {
    control: ControlHandle,
    headless: HeadlessHandle,
    iterations: Box<dyn Fn() -> u64 + Send>,
    outputs: Box<dyn Fn() -> Vec<OutputId> + Send>,
    ended: mpsc::Receiver<bool>,
    _directory: tempfile::TempDir,
}

impl Running {
    /// Builds the session and runs it on a thread of its own: the server is created and run on one thread, as its loop
    /// requires, and hands out what the test reads.
    fn start() -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let socket_path = directory.path().join("wayland-0.sock");
        let (handed, handed_rx) = mpsc::channel();
        let (ended, ended_rx) = mpsc::channel();
        thread::spawn(move || {
            let config = Config {
                socket_path: Some(socket_path),
                ..stock::config()
            };
            let backend = Headless::new();
            let headless = backend.handle();
            let server = Server::new(Box::new(backend), config).expect("the session starts");
            handed
                .send((server.control(), headless, server.frames(), server.observation()))
                .expect("the test is waiting for the session");
            let _ = ended.send(server.run().is_ok());
        });
        let (control, headless, frames, observation) = handed_rx.recv().expect("the session was built");
        Self {
            control,
            headless,
            iterations: Box::new(move || frames.lock().expect("the frame statistics").iterations),
            outputs: Box::new(move || observation.lock().expect("the observation").outputs().to_vec()),
            ended: ended_rx,
            _directory: directory,
        }
    }

    /// Stops the session and says how long its run took to end.
    fn stop(self) -> Duration {
        let asked = Instant::now();
        self.control.stop();
        let ok = self
            .ended
            .recv_timeout(Duration::from_secs(30))
            .expect("the loop did not end after it was asked to stop");
        assert!(ok, "a run that was stopped is not a failure");
        asked.elapsed()
    }
}

/// With no client, no input and nothing animating, the loop turns for the whole seconds of idle time the snapshot carries and
/// for nothing else: a handful of turns in three seconds, where the old idle timeout made thirty.
#[test]
fn an_idle_session_turns_about_once_a_second() {
    let session = Running::start();
    thread::sleep(Duration::from_millis(500));
    let before = (session.iterations)();
    thread::sleep(Duration::from_secs(3));
    let turns = (session.iterations)() - before;
    session.stop();
    assert!(turns <= 6, "an idle loop turned {turns} times in three seconds");
}

/// A stop wakes a loop that is sleeping. The loop would otherwise notice it at its next turn, up to a second away, so a
/// run that ends at once from any point of the second shows the wake. The rounds start the stop at different points of it.
#[test]
fn a_stop_ends_a_sleeping_loop_at_once() {
    for round in 0..5u64 {
        let session = Running::start();
        thread::sleep(Duration::from_millis(1_100 + round * 170));
        let took = session.stop();
        assert!(
            took < Duration::from_millis(400),
            "round {round}: the loop took {took:?} to end after a stop"
        );
    }
}

/// An output a handle connects while the loop sleeps appears at once, and not at the loop's next turn.
#[test]
fn a_request_a_handle_queues_wakes_a_sleeping_loop() {
    let session = Running::start();
    thread::sleep(Duration::from_millis(1_300));
    let before = (session.outputs)().len();
    session
        .headless
        .connect_virtual_output("HEADLESS-2", 640, 480)
        .expect("a virtual output");
    let asked = Instant::now();
    while (session.outputs)().len() == before {
        assert!(
            asked.elapsed() < Duration::from_millis(400),
            "the output was not connected within {:?} of the request",
            asked.elapsed()
        );
        thread::sleep(Duration::from_millis(5));
    }
    session.stop();
}
