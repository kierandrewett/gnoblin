//! The devkit's end of the devkit link: the display its session shows its outputs on, and the seat its input comes from.
//!
//! A session the devkit starts inherits the other end of a socket pair ([`gnoblin_proto::devkit_link`]): its headless
//! backend sends each output's finished frame over it, the frame a monitor would show (the lock scene while the session
//! is locked), and takes the devkit window's input from it. Nothing on the way is a screen cast or a remote-desktop
//! grant, so the session shows the same way locked or not.
//!
//! [`DisplayLink`] reads the link on a thread of its own. A frame in a GPU buffer is kept as its dmabuf, one in a memory
//! file is read into bytes there, and either waits as its output's newest frame until the window takes it
//! ([`DisplayHandle::take`]) and answers it ([`DisplayHandle::shown`]); only then does the session send that output's next
//! frame, so it draws at the rate the window shows frames. A compositor that takes the link says hello, and is answered
//! with the GPU formats the window imports ([`DisplayHandle::set_formats`]) and the host keyboard's keymap and modifiers.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::fs::FileExt as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use gnoblin_proto::devkit_link::{self, Buffer, MAX_MESSAGE, ToDevkit, ToSession, TouchPhase};

/// A frame in a GPU buffer the session drew into: its dmabuf and how its one plane is laid out.
#[derive(Debug)]
pub struct GpuFrame {
    /// The dmabuf.
    pub fd: OwnedFd,
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
    /// The bytes from one row to the next.
    pub stride: u32,
    /// Where the plane starts in the dmabuf, in bytes.
    pub offset: u32,
    /// The DRM format modifier.
    pub modifier: u64,
    /// The DRM fourcc.
    pub fourcc: u32,
}

/// A frame read from a memory file: red, green, blue and alpha bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryFrame {
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
    /// The bytes from one row to the next.
    pub stride: u32,
    /// The rows, `stride * height` bytes.
    pub data: Vec<u8>,
}

/// How a frame's pixels arrived.
#[derive(Debug)]
pub enum Pixels {
    /// In a GPU buffer.
    Gpu(GpuFrame),
    /// In memory.
    Memory(MemoryFrame),
}

/// One output's frame, as the window takes it.
#[derive(Debug)]
pub struct Frame {
    /// The frame's number, which [`DisplayHandle::shown`] answers.
    pub sequence: u64,
    /// The pixels.
    pub pixels: Pixels,
}

/// What the link's thread and its handles share.
#[derive(Default)]
struct Shared {
    /// Each output's newest frame, by connector.
    frames: Mutex<BTreeMap<String, Frame>>,
    /// How many frames arrived for each output.
    counts: Mutex<BTreeMap<String, u64>>,
    /// What repaints the window when a frame arrives.
    repaint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// What the window answers a compositor's hello with.
    hello: Mutex<Hello>,
    /// Memory frames the window is done with, whose allocations the next frames reuse.
    spare: Mutex<Vec<Vec<u8>>>,
    /// A compositor said hello and was answered.
    greeted: AtomicBool,
    /// The link ended.
    ended: AtomicBool,
}

/// The hello the window sends a compositor that takes the link.
#[derive(Default)]
struct Hello {
    /// A compositor said hello and waits for the formats.
    asked: bool,
    /// The GPU formats the window imports, once it knows them.
    formats: Option<Vec<(u32, u64)>>,
    /// The host keyboard's keymap.
    keymap: Option<Arc<[u8]>>,
    /// The host keyboard's modifiers.
    modifiers: Option<[u32; 4]>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The way to the session: what the window and the key reader call. Clones share one link.
#[derive(Clone)]
pub struct DisplayHandle {
    socket: Arc<OwnedFd>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for DisplayHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("DisplayHandle").finish_non_exhaustive()
    }
}

impl DisplayHandle {
    fn send(&self, message: &ToSession, fd: Option<std::os::fd::BorrowedFd<'_>>) {
        if self.shared.ended.load(Ordering::Relaxed) {
            return;
        }
        if let Err(error) = devkit_link::send(&*self.socket, &message.encode(), fd) {
            crate::log::debug!("a message to the session was not sent: {error}");
        }
    }

    /// Makes `repaint` the call that repaints the window when a frame arrives.
    pub fn set_repaint(&self, repaint: impl Fn() + Send + Sync + 'static) {
        *locked(&self.shared.repaint) = Some(Arc::new(repaint));
    }

    /// The GPU buffer formats the window imports, as DRM fourcc and modifier pairs (none: frames come in memory). A
    /// compositor that said hello is answered now; a later one when it does.
    pub fn set_formats(&self, formats: Vec<(u32, u64)>) {
        let answer = {
            let mut hello = locked(&self.shared.hello);
            hello.formats = Some(formats);
            std::mem::take(&mut hello.asked)
        };
        if answer {
            send_hello(self);
        }
    }

    /// Whether a compositor took the link and was answered, so input reaches the session.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.shared.greeted.load(Ordering::Relaxed) && !self.shared.ended.load(Ordering::Relaxed)
    }

    /// Whether the link ended (the session is gone).
    #[must_use]
    pub fn ended(&self) -> bool {
        self.shared.ended.load(Ordering::Relaxed)
    }

    /// The newest frame of output `connector`, when one arrived since the last take.
    #[must_use]
    pub fn take(&self, connector: &str) -> Option<Frame> {
        locked(&self.shared.frames).remove(connector)
    }

    /// How many frames output `connector` sent.
    #[must_use]
    pub fn frames(&self, connector: &str) -> u64 {
        locked(&self.shared.counts).get(connector).copied().unwrap_or(0)
    }

    /// The window showed frame `sequence` of output `connector`: the session may send the next.
    pub fn shown(&self, connector: &str, sequence: u64) {
        self.send(
            &ToSession::Shown {
                connector: connector.to_owned(),
                sequence,
            },
            None,
        );
    }

    /// The window could not import the GPU buffer of frame `sequence`: the output's frames come in memory from now on.
    pub fn refused(&self, connector: &str, sequence: u64) {
        self.send(
            &ToSession::Refused {
                connector: connector.to_owned(),
                sequence,
            },
            None,
        );
    }

    /// Gives back the bytes of a memory frame the window is done with, for the next frame to reuse.
    pub fn recycle(&self, data: Vec<u8>) {
        let mut spare = locked(&self.shared.spare);
        if spare.len() < 4 {
            spare.push(data);
        }
    }

    /// The host keyboard's `xkb_v1` keymap, which the session reads the key codes against.
    pub fn keymap(&self, keymap: Arc<[u8]>) {
        locked(&self.shared.hello).keymap = Some(Arc::clone(&keymap));
        if self.is_ready() {
            send_keymap(self, &keymap);
        }
    }

    /// The host keyboard's modifier state in its keymap's masks: depressed, latched, locked and the group.
    pub fn modifiers(&self, state: [u32; 4]) {
        locked(&self.shared.hello).modifiers = Some(state);
        let [depressed, latched, locked, group] = state;
        self.send(
            &ToSession::Modifiers {
                depressed,
                latched,
                locked,
                group,
            },
            None,
        );
    }

    /// A press or release of the evdev key `code`.
    pub fn key(&self, code: u32, pressed: bool) {
        self.send(&ToSession::Key { code, pressed }, None);
    }

    /// The pointer is at `(x, y)` in output `connector`'s logical coordinates.
    pub fn motion(&self, connector: &str, x: f64, y: f64) {
        self.send(
            &ToSession::Motion {
                connector: connector.to_owned(),
                x,
                y,
            },
            None,
        );
    }

    /// The pointer left the outputs.
    pub fn leave(&self) {
        self.send(&ToSession::Leave, None);
    }

    /// A press or release of the evdev button `code`.
    pub fn button(&self, code: u32, pressed: bool) {
        self.send(&ToSession::Button { code, pressed }, None);
    }

    /// A scroll in 120ths of a wheel step, positive right and down.
    pub fn axis(&self, horizontal: i32, vertical: i32) {
        if horizontal != 0 || vertical != 0 {
            self.send(&ToSession::Axis { horizontal, vertical }, None);
        }
    }

    /// The emulated touch point went through `phase` at `(x, y)` in output `connector`'s logical coordinates.
    pub fn touch(&self, connector: &str, phase: TouchPhase, x: f64, y: f64) {
        self.send(
            &ToSession::Touch {
                connector: connector.to_owned(),
                phase,
                x,
                y,
            },
            None,
        );
    }
}

/// Answers a compositor's hello: the formats, then the keymap and the modifiers the window knows.
fn send_hello(handle: &DisplayHandle) {
    let (formats, keymap, modifiers) = {
        let hello = locked(&handle.shared.hello);
        (
            hello.formats.clone().unwrap_or_default(),
            hello.keymap.clone(),
            hello.modifiers,
        )
    };
    // The window imports a GPU frame as soon as it comes, so it asks for complete buffers: no fence.
    handle.send(
        &ToSession::Hello {
            formats,
            waits_on_fence: false,
        },
        None,
    );
    handle.shared.greeted.store(true, Ordering::Relaxed);
    if let Some(keymap) = keymap {
        send_keymap(handle, &keymap);
    }
    if let Some(state) = modifiers {
        handle.modifiers(state);
    }
}

/// Sends `keymap` in a memory file.
fn send_keymap(handle: &DisplayHandle, keymap: &[u8]) {
    let made = rustix::fs::memfd_create(c"gnoblin-devkit-keymap", rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(io::Error::from)
        .and_then(|fd| {
            let file = std::fs::File::from(fd);
            file.write_all_at(keymap, 0)?;
            Ok(file)
        });
    match (made, u32::try_from(keymap.len())) {
        (Ok(file), Ok(size)) => handle.send(&ToSession::Keymap { size }, Some(file.as_fd())),
        (Err(error), _) => crate::log::warn!("the keymap could not be sent to the session: {error}"),
        (_, Err(_)) => crate::log::warn!("the host keyboard's keymap is too large to send"),
    }
}

/// The devkit's end of a session's link, read on a thread of its own until the session closes it or this is dropped.
pub struct DisplayLink {
    handle: DisplayHandle,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for DisplayLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("DisplayLink").finish_non_exhaustive()
    }
}

impl DisplayLink {
    /// Reads `socket`, the devkit's end of a link pair, from a thread of its own.
    ///
    /// # Errors
    ///
    /// When the thread cannot start.
    pub fn new(socket: OwnedFd) -> io::Result<Self> {
        let handle = DisplayHandle {
            socket: Arc::new(socket),
            shared: Arc::new(Shared::default()),
        };
        let thread = std::thread::Builder::new().name("devkit-display".to_owned()).spawn({
            let handle = handle.clone();
            move || read(&handle)
        })?;
        Ok(Self {
            handle,
            thread: Some(thread),
        })
    }

    /// A handle for the window and the key reader.
    #[must_use]
    pub fn handle(&self) -> DisplayHandle {
        self.handle.clone()
    }
}

impl Drop for DisplayLink {
    fn drop(&mut self) {
        // Shutting the socket down ends the reader's wait for the session.
        let _ = rustix::net::shutdown(&*self.handle.socket, rustix::net::Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The reader: frames and hellos, until the link ends.
fn read(handle: &DisplayHandle) {
    let mut buffer = [0u8; MAX_MESSAGE];
    loop {
        let received = match devkit_link::receive(&*handle.socket, &mut buffer) {
            Ok(Some(received)) => received,
            Ok(None) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                crate::log::warn!("{error}");
                continue;
            }
            Err(error) => {
                crate::log::warn!("the link to the session failed: {error}");
                break;
            }
        };
        match ToDevkit::decode(&buffer[..received.length]) {
            Ok(ToDevkit::Hello) => {
                let ready = {
                    let mut hello = locked(&handle.shared.hello);
                    hello.asked = hello.formats.is_none();
                    !hello.asked
                };
                if ready {
                    send_hello(handle);
                }
            }
            Ok(ToDevkit::Frame(frame)) => {
                let Some(fd) = received.fd else {
                    continue;
                };
                let pixels = match frame.buffer {
                    // Never fenced: the hello says this window does not wait on fences.
                    Buffer::Gpu {
                        fourcc,
                        modifier,
                        offset,
                        stride,
                        fenced: _,
                    } => Pixels::Gpu(GpuFrame {
                        fd,
                        width: frame.width,
                        height: frame.height,
                        stride,
                        offset,
                        modifier,
                        fourcc,
                    }),
                    Buffer::Memory { stride } => match read_memory(handle, &fd, frame.width, frame.height, stride) {
                        Ok(memory) => Pixels::Memory(memory),
                        Err(error) => {
                            crate::log::warn!("a frame of {} could not be read: {error}", frame.connector);
                            // The session waits for an answer: the frame counts as shown, and the next one comes.
                            handle.shown(&frame.connector, frame.sequence);
                            continue;
                        }
                    },
                };
                *locked(&handle.shared.counts)
                    .entry(frame.connector.clone())
                    .or_default() += 1;
                locked(&handle.shared.frames).insert(
                    frame.connector,
                    Frame {
                        sequence: frame.sequence,
                        pixels,
                    },
                );
                let repaint = locked(&handle.shared.repaint).clone();
                if let Some(repaint) = repaint {
                    repaint();
                }
            }
            Err(devkit_link::DecodeError::Unknown(_)) => {}
            Err(error) => crate::log::warn!("{error}"),
        }
    }
    handle.shared.ended.store(true, Ordering::Relaxed);
    let repaint = locked(&handle.shared.repaint).clone();
    if let Some(repaint) = repaint {
        repaint();
    }
}

/// The rows of a memory frame, read into a spare allocation when there is one.
fn read_memory(handle: &DisplayHandle, fd: &OwnedFd, width: u32, height: u32, stride: u32) -> io::Result<MemoryFrame> {
    let row = u64::from(width) * 4;
    if row == 0 || height == 0 || u64::from(stride) < row {
        return Err(io::Error::other(
            "a frame with no pixels or a stride shorter than its rows",
        ));
    }
    let length = usize::try_from(u64::from(stride) * u64::from(height)).map_err(io::Error::other)?;
    let mut data = locked(&handle.shared.spare).pop().unwrap_or_default();
    data.resize(length, 0);
    std::fs::File::from(fd.try_clone()?).read_exact_at(&mut data, 0)?;
    Ok(MemoryFrame {
        width,
        height,
        stride,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The session's end of a link, for a test.
    struct Session(OwnedFd);

    impl Session {
        fn send(&self, message: &ToDevkit, fd: Option<std::os::fd::BorrowedFd<'_>>) {
            devkit_link::send(&self.0, &message.encode(), fd).expect("sent");
        }

        fn next(&self) -> ToSession {
            let mut buffer = [0u8; MAX_MESSAGE];
            let received = devkit_link::receive(&self.0, &mut buffer)
                .expect("read")
                .expect("a message");
            ToSession::decode(&buffer[..received.length]).expect("a message")
        }
    }

    fn wait_for<T>(mut probe: impl FnMut() -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(found) = probe() {
                return found;
            }
            assert!(std::time::Instant::now() < deadline, "nothing came");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_hello_is_answered_once_the_formats_are_known_with_the_keymap() {
        let (devkit, session) = devkit_link::pair().expect("a pair");
        let link = DisplayLink::new(devkit).expect("a link");
        let handle = link.handle();
        let session = Session(session);
        handle.keymap(Arc::from(&b"xkb_keymap {};\0"[..]));
        session.send(&ToDevkit::Hello, None);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!handle.is_ready(), "no answer before the window knows its formats");
        handle.set_formats(vec![(0x3432_5258, 0)]);
        assert_eq!(
            session.next(),
            ToSession::Hello {
                formats: vec![(0x3432_5258, 0)],
                waits_on_fence: false,
            }
        );
        assert_eq!(session.next(), ToSession::Keymap { size: 15 });
        assert!(handle.is_ready());
    }

    #[test]
    fn a_memory_frame_waits_for_the_window_and_its_answer_reaches_the_session() {
        let (devkit, session) = devkit_link::pair().expect("a pair");
        let link = DisplayLink::new(devkit).expect("a link");
        let handle = link.handle();
        let session = Session(session);
        let memory = rustix::fs::memfd_create(c"frame", rustix::fs::MemfdFlags::CLOEXEC).expect("a memory file");
        let file = std::fs::File::from(memory);
        file.write_all_at(&[1, 2, 3, 255, 4, 5, 6, 255], 0).expect("written");
        let frame = devkit_link::Frame {
            connector: "HEADLESS-1".to_owned(),
            sequence: 9,
            width: 2,
            height: 1,
            buffer: Buffer::Memory { stride: 8 },
            damage: Vec::new(),
        };
        session.send(&ToDevkit::Frame(frame), Some(file.as_fd()));
        let taken = wait_for(|| handle.take("HEADLESS-1"));
        assert_eq!(taken.sequence, 9);
        let Pixels::Memory(memory) = taken.pixels else {
            panic!("a memory frame")
        };
        assert_eq!(memory.data, [1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(handle.frames("HEADLESS-1"), 1);
        handle.shown("HEADLESS-1", 9);
        assert_eq!(
            session.next(),
            ToSession::Shown {
                connector: "HEADLESS-1".to_owned(),
                sequence: 9
            }
        );
        drop(session);
        wait_for(|| handle.ended().then_some(()));
    }
}
