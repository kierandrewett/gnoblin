//! The wake of a loop that a handle queues work for from another thread.
//!
//! A [`crate::headless::HeadlessHandle`] or a [`crate::nested::NestedHandle`] queues a request (an output to connect,
//! an input event) that the backend applies in its next dispatch. The session's loop sleeps until a source it watches
//! fires, so the queue is not enough: the handle has to wake the loop as well, or the request waits for whatever wakes it
//! next. The backend registers a ping source when the session takes it ([`LoopWake::attach`]), and every handle it made
//! shares the ping.
//!
//! A handle used before the session runs wakes nothing, and needs to: the loop's first turn applies what was queued.

use std::io;
use std::sync::OnceLock;

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::ping::{Ping, make_ping};

/// The ping that wakes the loop the backend was registered in, shared by the backend and the handles it made.
#[derive(Debug, Default)]
pub(crate) struct LoopWake {
    ping: OnceLock<Ping>,
}

impl LoopWake {
    /// Makes [`LoopWake::wake`] wake `loop_handle`'s loop: a ping source that does no work of its own is registered, and
    /// the turn it wakes applies the queue. A backend registered in a second loop keeps its first.
    ///
    /// # Errors
    ///
    /// The ping or its source could not be created.
    pub(crate) fn attach<S>(&self, loop_handle: &LoopHandle<'static, S>) -> io::Result<()> {
        if self.ping.get().is_some() {
            return Ok(());
        }
        let (ping, source) = make_ping()?;
        loop_handle
            .insert_source(source, |(), _, _| {})
            .map_err(io::Error::other)?;
        // Another thread cannot have attached: the backend is registered from the loop's own thread.
        let _ = self.ping.set(ping);
        Ok(())
    }

    /// Wakes the loop, when the backend was registered in one.
    pub(crate) fn wake(&self) {
        if let Some(ping) = self.ping.get() {
            ping.ping();
        }
    }
}

/// A queue's lock that wakes the loop when the handle that holds it is done writing.
///
/// Every request a handle queues goes through one of these, so a request added later cannot forget the wake.
pub(crate) struct Queued<'a, T> {
    guard: std::sync::MutexGuard<'a, T>,
    wake: &'a LoopWake,
}

impl<'a, T> Queued<'a, T> {
    pub(crate) fn new(guard: std::sync::MutexGuard<'a, T>, wake: &'a LoopWake) -> Self {
        Self { guard, wake }
    }
}

impl<T> std::ops::Deref for Queued<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> std::ops::DerefMut for Queued<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

impl<T> Drop for Queued<'_, T> {
    fn drop(&mut self) {
        self.wake.wake();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use smithay::reexports::calloop::EventLoop;

    use super::*;

    /// A loop that sleeps with no timeout is woken by a wake from another thread. A wake made before the backend was
    /// registered woke nothing, and does not end the sleep that follows.
    #[test]
    fn a_wake_from_another_thread_ends_a_sleep_with_no_timeout() {
        let mut event_loop: EventLoop<'static, ()> = EventLoop::try_new().expect("an event loop");
        let wake = Arc::new(LoopWake::default());
        wake.wake();
        wake.attach(&event_loop.handle()).expect("a ping source");
        let waker = Arc::clone(&wake);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            waker.wake();
        });
        let began = Instant::now();
        event_loop.dispatch(None, &mut ()).expect("a dispatch");
        thread.join().expect("the waking thread");
        assert!(
            began.elapsed() >= Duration::from_millis(50),
            "the wake made before the backend was registered ended the sleep"
        );
    }

    /// Writing a queue through [`Queued`] wakes the loop once the write is done, so a request a handle adds cannot be
    /// left waiting for whatever wakes the loop next.
    #[test]
    fn a_write_to_a_queue_wakes_the_loop() {
        let mut event_loop: EventLoop<'static, ()> = EventLoop::try_new().expect("an event loop");
        let wake = LoopWake::default();
        wake.attach(&event_loop.handle()).expect("a ping source");
        let queue = Mutex::new(Vec::new());
        {
            let mut queued = Queued::new(queue.lock().expect("the queue"), &wake);
            queued.push(1);
        }
        let began = Instant::now();
        event_loop
            .dispatch(Some(Duration::from_secs(5)), &mut ())
            .expect("a dispatch");
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "the queue's write woke the loop"
        );
        assert_eq!(*queue.lock().expect("the queue"), vec![1]);
    }

    /// A backend registered in a second loop keeps waking the first.
    #[test]
    fn a_second_registration_keeps_the_first_loop() {
        let mut first: EventLoop<'static, ()> = EventLoop::try_new().expect("an event loop");
        let second: EventLoop<'static, ()> = EventLoop::try_new().expect("an event loop");
        let wake = LoopWake::default();
        wake.attach(&first.handle()).expect("the first ping source");
        wake.attach(&second.handle()).expect("the second registration");
        wake.wake();
        let began = Instant::now();
        first
            .dispatch(Some(Duration::from_secs(5)), &mut ())
            .expect("a dispatch");
        assert!(began.elapsed() < Duration::from_secs(2), "the first loop was woken");
    }
}
