//! The devkit's end of the devkit link: the display its session shows its outputs on, and the seat its input comes from.
//!
//! A session the devkit starts inherits the other end of a socket pair ([`gnoblin_proto::devkit_link`]): its headless
//! backend sends each output's finished frame over it, the frame a monitor would show (the lock scene while the session
//! is locked), and takes the devkit window's input from it. Nothing on the way is a screen cast or a remote-desktop
//! grant, so the session shows the same way locked or not.
//!
//! [`DisplayLink`] reads the link on a thread of its own. A frame in a GPU buffer is kept as its dmabuf, one in a memory
//! file is mapped (or read into bytes, see [`FrameBytes`]), and either waits as its output's newest frame until the
//! window takes it ([`DisplayHandle::take`]) and answers it ([`DisplayHandle::shown`]); only then does the session send
//! that output's next frame, so it draws at the rate the window shows frames. A compositor that takes the link says
//! hello, and is answered with the GPU formats the window imports ([`DisplayHandle::set_formats`]) and the host
//! keyboard's keymap and modifiers.
//!
//! The session writes each output's frames into one memory file for as long as the output keeps its size, and sends a
//! new descriptor of it with every frame. A file the session sealed against shrinking and growing is mapped once and
//! the mapping kept for the frames after it, so a frame costs no copy before the window uploads it; a file without
//! those seals could be cut short under a mapping (a read past its end kills the reader), so its rows are read.

use std::collections::BTreeMap;
use std::io;
use std::ops::Deref;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::fs::FileExt as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use gnoblin_proto::devkit_link::{self, Buffer, MAX_MESSAGE, ToDevkit, ToSession, TouchPhase};

/// What the desktop said of showing one frame: the session tells its clients this in their presentation feedback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    /// When, in nanoseconds on `CLOCK_MONOTONIC`; zero when the desktop gave no time.
    pub time_ns: u64,
    /// The refresh period of the monitor that showed it, in nanoseconds; zero when the desktop states none.
    pub refresh_ns: u32,
    /// Whether it was shown at a vertical blank.
    pub vsync: bool,
    /// Whether `time_ns` is the display's own clock.
    pub hardware: bool,
}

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

/// A frame from a memory file: red, green, blue and alpha bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryFrame {
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
    /// The bytes from one row to the next.
    pub stride: u32,
    /// The rows, `stride * height` bytes.
    pub data: FrameBytes,
}

/// A memory frame's rows: the session's memory file mapped, or read into bytes of the window's own.
///
/// Mapped rows are the session's file itself. The session writes an output's next frame into it only once the window
/// answered this one ([`DisplayHandle::shown`]), so the rows hold this frame until then; they are not to be read after.
#[derive(Clone)]
pub enum FrameBytes {
    /// The first `.1` bytes of the session's memory file, mapped.
    Mapped(Arc<mapped::Mapping>, usize),
    /// Read into an allocation of the window's.
    Read(Vec<u8>),
}

impl Deref for FrameBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Mapped(mapping, length) => &mapping.bytes()[..*length],
            Self::Read(bytes) => bytes,
        }
    }
}

impl PartialEq for FrameBytes {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for FrameBytes {}

impl std::fmt::Debug for FrameBytes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self {
            Self::Mapped(..) => "Mapped",
            Self::Read(_) => "Read",
        };
        formatter.debug_struct(kind).field("length", &self.len()).finish()
    }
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
    /// Each output's sealed memory file, mapped, by connector.
    mapped: Mutex<BTreeMap<String, Arc<mapped::Mapping>>>,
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

    /// The window of output `connector` is on a monitor that refreshes at `refresh_mhz` millihertz: the session states it
    /// on the output.
    pub fn refresh(&self, connector: &str, refresh_mhz: u32) {
        self.send(
            &ToSession::Refresh {
                connector: connector.to_owned(),
                refresh_mhz,
            },
            None,
        );
    }

    /// The desktop showed frame `sequence` of output `connector`, as `shown` says.
    pub fn presented(&self, connector: &str, sequence: u64, shown: Shown) {
        self.send(
            &ToSession::Presented {
                connector: connector.to_owned(),
                sequence,
                time_ns: shown.time_ns,
                refresh_ns: shown.refresh_ns,
                vsync: shown.vsync,
                hardware: shown.hardware,
            },
            None,
        );
    }

    /// Gives back the bytes of a memory frame the window is done with: read bytes are kept for the next frame to reuse.
    pub fn recycle(&self, data: FrameBytes) {
        let FrameBytes::Read(data) = data else {
            return;
        };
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

    /// The evdev keys `keys` pressed in order and released in the reverse order: a chord, as the keyboard would type
    /// it ([`crate::chords::edges`]).
    pub fn chord(&self, keys: &[u32]) {
        for (code, pressed) in crate::chords::edges(keys) {
            self.key(code, pressed);
        }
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
    // The reader waits on a fenced GPU frame's sync file before the window sees the frame ([`copy_done`]).
    handle.send(
        &ToSession::Hello {
            formats,
            waits_on_fence: true,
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
                    Buffer::Gpu {
                        fourcc,
                        modifier,
                        offset,
                        stride,
                        fenced,
                    } => {
                        // The session's copy into the buffer may still run: the window reads it once the copy is done.
                        if fenced && !copy_done(received.fence.as_ref(), FENCE_PATIENCE) {
                            crate::log::warn!(
                                "a frame of {} was skipped: its copy did not complete in time",
                                frame.connector
                            );
                            // The session waits for an answer: the frame counts as shown, and the next one comes.
                            handle.shown(&frame.connector, frame.sequence);
                            continue;
                        }
                        Pixels::Gpu(GpuFrame {
                            fd,
                            width: frame.width,
                            height: frame.height,
                            stride,
                            offset,
                            modifier,
                            fourcc,
                        })
                    }
                    Buffer::Memory { stride } => {
                        match read_memory(handle, &frame.connector, &fd, frame.width, frame.height, stride) {
                            Ok(memory) => Pixels::Memory(memory),
                            Err(error) => {
                                crate::log::warn!("a frame of {} could not be read: {error}", frame.connector);
                                // The session waits for an answer: the frame counts as shown, and the next one comes.
                                handle.shown(&frame.connector, frame.sequence);
                                continue;
                            }
                        }
                    }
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

/// How long the reader waits for the session's copy into a fenced GPU frame before it skips the frame.
const FENCE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether the session's copy into a fenced frame's buffer is done: `fence`, the frame's sync file, signals within
/// `patience` (a signalled sync file polls readable). A fenced frame that came without one is taken as not done.
fn copy_done(fence: Option<&OwnedFd>, patience: std::time::Duration) -> bool {
    let Some(fence) = fence else {
        return false;
    };
    let deadline = std::time::Instant::now() + patience;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match gnoblin_client::wait_readable(&[fence.as_fd()], left) {
            Ok(true) => return true,
            // A signal cut the wait short; the deadline still holds.
            Ok(false) if !left.is_zero() => {}
            Ok(false) | Err(_) => return false,
        }
    }
}

/// The rows of a memory frame of output `connector`: the output's mapping of the file when the session sealed it
/// ([`mapped_file`]), else read into a spare allocation when there is one.
fn read_memory(
    handle: &DisplayHandle,
    connector: &str,
    fd: &OwnedFd,
    width: u32,
    height: u32,
    stride: u32,
) -> io::Result<MemoryFrame> {
    let row = u64::from(width) * 4;
    if row == 0 || height == 0 || u64::from(stride) < row {
        return Err(io::Error::other(
            "a frame with no pixels or a stride shorter than its rows",
        ));
    }
    let length = usize::try_from(u64::from(stride) * u64::from(height)).map_err(io::Error::other)?;
    let data = match mapped_file(handle, connector, fd, length)? {
        Some(mapping) => FrameBytes::Mapped(mapping, length),
        None => {
            let mut data = locked(&handle.shared.spare).pop().unwrap_or_default();
            data.resize(length, 0);
            std::fs::File::from(fd.try_clone()?).read_exact_at(&mut data, 0)?;
            FrameBytes::Read(data)
        }
    };
    Ok(MemoryFrame {
        width,
        height,
        stride,
        data,
    })
}

/// Output `connector`'s mapping of the memory file `fd`, whose frame is `length` bytes, when the session sealed the file
/// against shrinking and growing: the mapping kept from the frame before when the file is the same (its inode), else a
/// new one. [`None`] for a file without both seals, which is read instead.
fn mapped_file(
    handle: &DisplayHandle,
    connector: &str,
    fd: &OwnedFd,
    length: usize,
) -> io::Result<Option<Arc<Mapping>>> {
    let sealed = rustix::fs::fcntl_get_seals(fd)
        .is_ok_and(|seals| seals.contains(rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::GROW));
    let mut kept = locked(&handle.shared.mapped);
    if !sealed {
        kept.remove(connector);
        return Ok(None);
    }
    let stat = rustix::fs::fstat(fd)?;
    let size = usize::try_from(stat.st_size).map_err(io::Error::other)?;
    if size < length {
        return Err(io::Error::other("a frame longer than its memory file"));
    }
    let file = (stat.st_dev, stat.st_ino);
    if let Some(mapping) = kept.get(connector)
        && mapping.file() == (file, size)
    {
        return Ok(Some(Arc::clone(mapping)));
    }
    let mapping = Arc::new(Mapping::new(fd, size, file)?);
    kept.insert(connector.to_owned(), Arc::clone(&mapping));
    Ok(Some(mapping))
}

pub use mapped::Mapping;

/// The one place the display maps memory: `mmap` and the bytes it answers are `unsafe`.
mod mapped {
    #![allow(unsafe_code)]

    use std::ffi::c_void;
    use std::io;
    use std::os::fd::AsFd;
    use std::ptr::NonNull;

    /// A sealed memory file of the session's, mapped whole and read-only.
    pub struct Mapping {
        address: NonNull<c_void>,
        length: usize,
        /// The file's device and inode.
        file: (u64, u64),
    }

    // SAFETY: the mapping is read-only and owned by this value alone; reading it from any thread is reading memory.
    unsafe impl Send for Mapping {}
    // SAFETY: as above; nothing is written through it.
    unsafe impl Sync for Mapping {}

    impl Mapping {
        /// Maps the first `length` bytes of `fd`, the file `file` (device and inode), which is sealed against shrinking
        /// and at least `length` bytes long.
        pub(super) fn new(fd: impl AsFd, length: usize, file: (u64, u64)) -> io::Result<Self> {
            // SAFETY: a new shared read-only mapping, no longer than the file, which its seal keeps from shrinking, so
            // every byte of it stays backed by the file.
            let address = unsafe {
                rustix::mm::mmap(
                    std::ptr::null_mut(),
                    length,
                    rustix::mm::ProtFlags::READ,
                    rustix::mm::MapFlags::SHARED,
                    fd,
                    0,
                )
            }?;
            let address = NonNull::new(address).ok_or_else(|| io::Error::other("mmap answered a null address"))?;
            Ok(Self { address, length, file })
        }

        /// The file mapped (device and inode) and the bytes mapped.
        pub(super) fn file(&self) -> ((u64, u64), usize) {
            (self.file, self.length)
        }

        /// The mapped bytes.
        #[must_use]
        pub fn bytes(&self) -> &[u8] {
            // SAFETY: `address` is a live mapping of `length` readable bytes until `drop`, which needs `&mut self`.
            unsafe { std::slice::from_raw_parts(self.address.as_ptr().cast::<u8>(), self.length) }
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            // SAFETY: the mapping `new` made, given up once; no slice of it outlives `self`.
            let _ = unsafe { rustix::mm::munmap(self.address.as_ptr(), self.length) };
        }
    }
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
                waits_on_fence: true,
            }
        );
        assert_eq!(session.next(), ToSession::Keymap { size: 15 });
        assert!(handle.is_ready());
    }

    /// A fenced GPU frame of output HEADLESS-1, with a stand-in buffer and `fence` as its sync file (a socket, which polls
    /// readable once its peer writes, as a sync file does once signalled).
    fn send_fenced(session: &Session, sequence: u64, fence: std::os::fd::BorrowedFd<'_>) {
        let buffer = rustix::fs::memfd_create(c"buffer", rustix::fs::MemfdFlags::CLOEXEC).expect("a buffer");
        let frame = devkit_link::Frame {
            connector: "HEADLESS-1".to_owned(),
            sequence,
            width: 2,
            height: 1,
            buffer: Buffer::Gpu {
                fourcc: 0x3432_5258,
                modifier: 0,
                offset: 0,
                stride: 8,
                fenced: true,
            },
            damage: Vec::new(),
        };
        devkit_link::send_with(&session.0, &ToDevkit::Frame(frame).encode(), &[buffer.as_fd(), fence]).expect("sent");
    }

    #[test]
    fn a_fenced_frame_reaches_the_window_once_its_fence_signals() {
        let (devkit, session) = devkit_link::pair().expect("a pair");
        let link = DisplayLink::new(devkit).expect("a link");
        let handle = link.handle();
        let session = Session(session);
        let (fence, signal) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        send_fenced(&session, 4, fence.as_fd());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(handle.take("HEADLESS-1").is_none(), "no frame before its copy is done");
        std::io::Write::write_all(&mut &signal, b"x").expect("signalled");
        let taken = wait_for(|| handle.take("HEADLESS-1"));
        assert_eq!(taken.sequence, 4);
        assert!(matches!(taken.pixels, Pixels::Gpu(_)));
    }

    #[test]
    fn a_fenced_frame_whose_fence_never_signals_is_skipped_and_answered() {
        let (devkit, session) = devkit_link::pair().expect("a pair");
        let link = DisplayLink::new(devkit).expect("a link");
        let handle = link.handle();
        let session = Session(session);
        let (fence, _signal) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        send_fenced(&session, 5, fence.as_fd());
        assert_eq!(
            session.next(),
            ToSession::Shown {
                connector: "HEADLESS-1".to_owned(),
                sequence: 5
            },
            "the session gets its buffer back after the patience"
        );
        assert!(handle.take("HEADLESS-1").is_none());
    }

    #[test]
    fn the_wait_on_a_fence_ends_when_it_signals_or_the_patience_does() {
        let (fence, signal) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let began = std::time::Instant::now();
        let fence = OwnedFd::from(fence);
        assert!(!copy_done(Some(&fence), std::time::Duration::from_millis(50)));
        assert!(began.elapsed() >= std::time::Duration::from_millis(50));
        assert!(
            !copy_done(None, std::time::Duration::from_secs(5)),
            "a fenced frame without its sync file"
        );
        std::io::Write::write_all(&mut &signal, b"x").expect("signalled");
        assert!(copy_done(Some(&fence), std::time::Duration::from_secs(5)));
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
        assert_eq!(*memory.data, [1, 2, 3, 255, 4, 5, 6, 255]);
        assert!(
            matches!(memory.data, FrameBytes::Read(_)),
            "a file the session did not seal is read, not mapped"
        );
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

    #[test]
    fn a_sealed_memory_file_is_mapped_once_and_shows_each_frame_written_into_it() {
        let (devkit, session) = devkit_link::pair().expect("a pair");
        let link = DisplayLink::new(devkit).expect("a link");
        let handle = link.handle();
        let session = Session(session);
        let flags = rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING;
        let file = std::fs::File::from(rustix::fs::memfd_create(c"frame", flags).expect("a memory file"));
        file.set_len(8).expect("sized");
        rustix::fs::fcntl_add_seals(&file, rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::GROW)
            .expect("sealed");
        let mut kept = None;
        for (sequence, pixels) in [(1, [1, 2, 3, 255, 4, 5, 6, 255]), (2, [7, 8, 9, 255, 10, 11, 12, 255])] {
            file.write_all_at(&pixels, 0).expect("written");
            let frame = devkit_link::Frame {
                connector: "HEADLESS-1".to_owned(),
                sequence,
                width: 2,
                height: 1,
                buffer: Buffer::Memory { stride: 8 },
                damage: Vec::new(),
            };
            session.send(&ToDevkit::Frame(frame), Some(file.as_fd()));
            let Pixels::Memory(memory) = wait_for(|| handle.take("HEADLESS-1")).pixels else {
                panic!("a memory frame")
            };
            assert_eq!(*memory.data, pixels, "frame {sequence} as the session wrote it");
            let FrameBytes::Mapped(mapping, _) = memory.data else {
                panic!("a sealed file is mapped, not read")
            };
            if let Some(first) = &kept {
                assert!(
                    Arc::ptr_eq(first, &mapping),
                    "the next frame in the file reuses the mapping"
                );
            }
            kept = Some(mapping);
            handle.shown("HEADLESS-1", sequence);
            assert_eq!(
                session.next(),
                ToSession::Shown {
                    connector: "HEADLESS-1".to_owned(),
                    sequence
                }
            );
        }
    }
}
