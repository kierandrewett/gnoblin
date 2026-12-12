//! A program's socket on the compositor's side: a reader thread and a writer thread, so the plugin host thread never blocks on a
//! program.
//!
//! The reader cuts what arrives into messages, keeps them in the inbox and wakes the host thread. The writer sends what the host
//! thread queues, in order; more than [`OUTBOX_LIMIT`] bytes waiting means the program stopped reading, and the link says so
//! ([`Link::overflowed`]) instead of growing. The host thread may also wait a bounded time for what arrives
//! ([`Link::wait_incoming`]), which an ask of an implemented method does.

use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Instant;

use gnoblin_bridge_client::wire::{Frames, Message};
use rustix::net::{AddressFamily, Shutdown, SocketFlags, SocketType};

/// The most bytes that may wait to be sent to one program.
pub(crate) const OUTBOX_LIMIT: usize = 16 << 20;

/// What the reader thread hands the host thread.
pub(crate) enum Incoming {
    Message(Message),
    /// The program closed its end, or the socket failed.
    Closed(String),
    /// The program sent something that is not the protocol: it is killed and counted as a crash.
    Malformed(String),
}

/// One program's socket.
pub(crate) struct Link {
    outbox: Mutex<Option<Sender<Vec<u8>>>>,
    queued: Arc<AtomicUsize>,
    overflowed: AtomicBool,
    inbox: Arc<Inbox>,
}

/// What the reader kept, and the signal that it kept something.
#[derive(Default)]
struct Inbox {
    items: Mutex<VecDeque<Incoming>>,
    arrived: Condvar,
}

impl Link {
    /// A socket pair: the link over the host's end, and the program's end, which the program inherits. `wake` runs on the reader
    /// thread after it kept something.
    ///
    /// # Errors
    ///
    /// The pair or a thread could not be made.
    pub(crate) fn open(wake: fn()) -> std::io::Result<(Arc<Link>, OwnedFd)> {
        let (ours, theirs) =
            rustix::net::socketpair(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
        let socket = Arc::new(ours);
        let (sender, frames) = mpsc::channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let inbox = Arc::new(Inbox::default());
        {
            let socket = Arc::clone(&socket);
            let inbox = Arc::clone(&inbox);
            std::thread::Builder::new()
                .name("gnoblin-bridge-read".to_owned())
                .spawn(move || read_loop(&socket, &inbox, wake))?;
        }
        {
            let queued = Arc::clone(&queued);
            std::thread::Builder::new()
                .name("gnoblin-bridge-write".to_owned())
                .spawn(move || write_loop(&socket, &frames, &queued))?;
        }
        let link = Link {
            outbox: Mutex::new(Some(sender)),
            queued,
            overflowed: AtomicBool::new(false),
            inbox,
        };
        Ok((Arc::new(link), theirs))
    }

    /// Queues `message` for the program. False when it was not queued: the link is closed, or the program is not reading and
    /// [`OUTBOX_LIMIT`] would be passed (the link is then [`overflowed`](Self::overflowed)).
    pub(crate) fn send(&self, message: &Message) -> bool {
        let frame = message.frame();
        let len = frame.len();
        if self.queued.fetch_add(len, Ordering::AcqRel) + len > OUTBOX_LIMIT {
            self.queued.fetch_sub(len, Ordering::AcqRel);
            self.overflowed.store(true, Ordering::Release);
            return false;
        }
        let outbox = self.outbox.lock().unwrap_or_else(PoisonError::into_inner);
        let sent = outbox.as_ref().is_some_and(|sender| sender.send(frame).is_ok());
        if !sent {
            self.queued.fetch_sub(len, Ordering::AcqRel);
        }
        sent
    }

    /// Sends nothing more: the writer sends what is queued, then closes the host's end for writing, and the program reads the end
    /// of the stream after the last frame.
    pub(crate) fn close(&self) {
        self.outbox.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// Whether more than [`OUTBOX_LIMIT`] bytes would have waited for the program.
    pub(crate) fn overflowed(&self) -> bool {
        self.overflowed.load(Ordering::Acquire)
    }

    /// Everything the reader kept since the last call, oldest first.
    pub(crate) fn take_incoming(&self) -> Vec<Incoming> {
        self.inbox
            .items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }

    /// Everything the reader kept, waiting until it kept something or `until` passed (then nothing).
    pub(crate) fn wait_incoming(&self, until: Instant) -> Vec<Incoming> {
        let mut items = self.inbox.items.lock().unwrap_or_else(PoisonError::into_inner);
        while items.is_empty() {
            let Some(left) = until
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
            else {
                return Vec::new();
            };
            items = self
                .inbox
                .arrived
                .wait_timeout(items, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        items.drain(..).collect()
    }

    /// Puts `incoming` back before what waits, in order, for the next [`take_incoming`](Self::take_incoming).
    pub(crate) fn put_back(&self, incoming: Vec<Incoming>) {
        let mut items = self.inbox.items.lock().unwrap_or_else(PoisonError::into_inner);
        for item in incoming.into_iter().rev() {
            items.push_front(item);
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.close();
    }
}

fn keep(inbox: &Inbox, incoming: Incoming) {
    inbox
        .items
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(incoming);
    inbox.arrived.notify_all();
}

/// Reads until the program closes its end: each whole message goes to the inbox, then `wake` runs.
fn read_loop(socket: &OwnedFd, inbox: &Inbox, wake: fn()) {
    let mut frames = Frames::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match rustix::io::read(socket, &mut buf) {
            Ok(0) => {
                keep(inbox, Incoming::Closed("the program closed the bridge".to_owned()));
                wake();
                return;
            }
            Ok(n) => n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => {
                keep(inbox, Incoming::Closed(format!("the bridge's socket failed: {error}")));
                wake();
                return;
            }
        };
        frames.extend(&buf[..n]);
        let mut kept = false;
        loop {
            match frames.pop() {
                Ok(Some(message)) => {
                    keep(inbox, Incoming::Message(message));
                    kept = true;
                }
                Ok(None) => break,
                Err(error) => {
                    keep(inbox, Incoming::Malformed(error.to_string()));
                    wake();
                    return;
                }
            }
        }
        if kept {
            wake();
        }
    }
}

/// Sends each queued frame in order until the link closes, then closes the host's end for writing.
fn write_loop(socket: &OwnedFd, frames: &Receiver<Vec<u8>>, queued: &AtomicUsize) {
    let mut failed = false;
    for frame in frames {
        let len = frame.len();
        let mut at = 0;
        while !failed && at < len {
            match rustix::io::write(socket, &frame[at..]) {
                Ok(0) => failed = true,
                Ok(n) => at += n,
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => failed = true,
            }
        }
        queued.fetch_sub(len, Ordering::AcqRel);
    }
    let _ = rustix::net::shutdown(socket, Shutdown::Write);
}
