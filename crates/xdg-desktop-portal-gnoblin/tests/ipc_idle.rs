//! The IPC thread sleeps until there is something to do.
//!
//! The loop used to read its socket with a 20 ms timeout, so an idle portal woke about fifty times a second to find nothing.
//! It now sleeps in `poll(2)` on the compositor's socket and on a descriptor a handler pokes when it queues a command. These
//! tests run the real loop over a real socket pair and count the reads it makes: none while idle, and the loop still serves a
//! handler's command, reads what the compositor sends, and ends when the compositor hangs up.

mod support;

use std::io::Read as _;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use gnoblin_client::wire;
use gnoblin_client::{Client, Transport as ClientTransport, UnixTransport};
use gnoblin_model::{ObjectId, ObjectView, Observation, Revision, TypeKey, Value};
use gnoblin_proto::{CodecError, Envelope, Handshake, Transport, Version, write_frame};
use support::bus::Bus;
use xdg_desktop_portal_gnoblin::{Backends, IpcHost, Portal};
use zbus::connection::Builder;

const DEADLINE: Duration = Duration::from_secs(10);

fn version() -> Version {
    Version::new(0, 2, 0)
}

/// A socket transport that counts the frames it is asked to read, and skips the handshake the far end would have to answer.
struct Counting {
    inner: UnixTransport,
    reads: Arc<AtomicUsize>,
}

impl Transport for Counting {
    fn send(&mut self, envelope: &Envelope, fds: &[BorrowedFd<'_>]) -> Result<(), CodecError> {
        self.inner.send(envelope, fds)
    }

    fn receive(&mut self, fds: &mut Vec<OwnedFd>) -> Result<Option<Envelope>, CodecError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.receive(fds)
    }
}

impl ClientTransport for Counting {
    fn send_handshake(&mut self, _frame: &Handshake) -> Result<(), gnoblin_client::HandshakeError> {
        Ok(())
    }

    fn receive_handshake(&mut self) -> Result<Handshake, gnoblin_client::HandshakeError> {
        Ok(Handshake::accept(version()))
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> Result<(), gnoblin_client::ClientError> {
        ClientTransport::set_read_timeout(&mut self.inner, timeout)
    }

    fn has_input(&self) -> bool {
        self.inner.has_input()
    }

    fn wait_fd(&self) -> Option<BorrowedFd<'_>> {
        self.inner.wait_fd()
    }
}

/// A running loop over a socket pair: the compositor's end, the handler's handle, the read count, and a channel that says
/// when the loop thread has ended.
struct Running {
    compositor: UnixStream,
    host: IpcHost,
    reads: Arc<AtomicUsize>,
    ended: mpsc::Receiver<()>,
    _portal: Portal,
    _bus: Bus,
}

fn start() -> Running {
    let bus = Bus::start();
    let (near, compositor) = UnixStream::pair().expect("a socket pair");
    let reads = Arc::new(AtomicUsize::new(0));
    let transport = Counting {
        inner: UnixTransport::from_stream(near).expect("a transport"),
        reads: Arc::clone(&reads),
    };
    let client = Client::connect(transport, version()).expect("the handshake is skipped");
    let (host, ipc_loop) = IpcHost::pair(client);
    let connection = futures_lite::future::block_on(Builder::address(bus.address()).build()).expect("the private bus");
    let portal = Portal::new(connection, Box::new(host.clone()), Backends::default(), 60_000, true);
    let (ended_tx, ended) = mpsc::channel();
    let looped = portal.clone();
    std::thread::spawn(move || {
        ipc_loop.run(looped);
        let _ = ended_tx.send(());
    });
    let running = Running {
        compositor,
        host,
        reads,
        ended,
        _portal: portal,
        _bus: bus,
    };
    // The loop subscribes first and waits for the answer; the compositor refuses it, which the loop logs and carries on from.
    let subscribe = gnoblin_proto::read_frame(&mut &running.compositor)
        .expect("the loop writes a frame")
        .expect("the loop did not hang up");
    let refusal = Envelope::error(
        wire::NAMESPACE,
        wire::member::SUBSCRIBE,
        subscribe.request_id,
        "unknown-slot",
        "no settings object in this test",
    );
    write_frame(&mut &running.compositor, &refusal).expect("the compositor answers");
    running.settle();
    running
}

impl Running {
    /// Lets the loop finish its start, and takes what it wrote.
    fn settle(&self) {
        std::thread::sleep(Duration::from_millis(500));
        self.compositor.set_nonblocking(true).expect("nonblocking");
        let mut sink = [0_u8; 4096];
        while (&self.compositor).read(&mut sink).is_ok_and(|read| read > 0) {}
        self.compositor.set_nonblocking(false).expect("blocking");
    }
}

fn icon_theme(theme: &str) -> Envelope {
    wire::observation(&Observation::Opened {
        view: ObjectView::new(
            ObjectId::new(1),
            TypeKey::new("gnoblin", "settings"),
            std::iter::once(("icon_theme".to_owned(), Value::Text(theme.to_owned()))).collect(),
        ),
        revision: Revision::ZERO,
    })
}

#[test]
fn an_idle_loop_reads_nothing() {
    let running = start();
    let before = running.reads.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1500));
    let idle = running.reads.load(Ordering::SeqCst) - before;
    // A 20 ms timed read would make about seventy of these in the time.
    assert!(idle == 0, "an idle loop read its socket {idle} times in 1.5 s");
}

#[test]
fn a_command_a_handler_queues_wakes_a_sleeping_loop() {
    let running = start();
    let host = running.host.clone();
    std::thread::spawn(move || {
        // The loop sends this to the compositor, which never answers: the handler is left waiting, as it would be.
        let _ = host.capture_screen();
    });
    running
        .compositor
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("a read timeout");
    let started = Instant::now();
    let mut first = [0_u8; 1];
    (&running.compositor)
        .read_exact(&mut first)
        .expect("the loop sent the command to the compositor");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the loop took {:?} to serve a queued command",
        started.elapsed()
    );
}

#[test]
fn a_frame_from_the_compositor_wakes_a_sleeping_loop() {
    let running = start();
    let before = running.reads.load(Ordering::SeqCst);
    write_frame(&mut &running.compositor, &icon_theme("first")).expect("the compositor writes");
    let deadline = Instant::now() + DEADLINE;
    while running.reads.load(Ordering::SeqCst) == before {
        assert!(Instant::now() < deadline, "the loop never read the frame");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_compositor_that_hangs_up_ends_the_loop_promptly() {
    let running = start();
    let Running { compositor, ended, .. } = &running;
    compositor
        .shutdown(std::net::Shutdown::Both)
        .expect("the compositor hangs up");
    ended
        .recv_timeout(Duration::from_secs(2))
        .expect("the loop ended after the compositor hung up");
}
