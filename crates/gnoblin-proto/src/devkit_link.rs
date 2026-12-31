//! The devkit link: the display the developer viewer (`gnoblin-devkit`) is to the headless session it starts.
//!
//! The devkit shows each output of its session in a window of its own and sends that window's input in. It does so over
//! one `SOCK_SEQPACKET` socket pair it makes before it starts the session: its own end, and the session's end, which the
//! session inherits under [`LINK_VARIABLE`] (the guardian hands it to each compositor it starts, and to nothing else). No
//! path names the link, so no other process can reach it, and it is no IPC member: it carries a display's traffic, not a
//! client's requests.
//!
//! The session's headless backend draws each output as it always does and hands the finished frame over: the frame a
//! monitor would scan out (the lock scene while the session is locked), never a capture of it. Each [`Frame`] carries
//! one descriptor: a dmabuf the session drew into ([`Buffer::Gpu`]), or a memory file holding the pixels as RGBA bytes
//! ([`Buffer::Memory`]) when the session draws in software or the devkit imports no GPU buffer. The devkit shows the
//! frame and answers [`ToSession::Shown`] (or [`ToSession::Refused`] for a GPU buffer it could not import), and only then
//! is the output's next frame sent: the session draws at the rate the devkit shows frames, and nothing while the devkit
//! shows none. A devkit that says in its hello that it waits on fences may get a GPU frame before the session's copy
//! into it is complete: such a frame is `fenced` and carries a second descriptor, a sync file that signals when the copy
//! is done, which the devkit waits on before it reads the buffer. Every other GPU frame is complete when it is sent.
//!
//! A compositor that takes the link says [`ToDevkit::Hello`] first (again when the guardian starts it again), and the
//! devkit answers with [`ToSession::Hello`], the GPU buffer formats it imports, and its keymap; then input:
//! keys as evdev codes read against the keymap it sends ([`ToSession::Keymap`], a memory file), the pointer in an output's
//! logical coordinates, buttons, scroll in 120ths of a wheel step, and touch.
//!
//! The devkit also says what the desktop it runs on does with the picture: [`ToSession::Refresh`], the refresh rate of
//! the monitor an output's window is on, which the session states on the output (a client that paces by the output's
//! refresh then paces by the screen it is shown on), and [`ToSession::Presented`], when the desktop showed a frame, which
//! the session's clients are told in their presentation feedback in place of the time the frame was sent.
//!
//! Every message is one datagram: a kind byte, then its fields little-endian, a text as a 16-bit length and its bytes.
//! A message of a kind this build does not know is skipped by the reader, so either side may add one.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::cmsg_space;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer, SendAncillaryMessage,
    SendFlags, recvmsg, sendmsg,
};

/// The variable that carries the session's end of the link, as a descriptor number.
pub const LINK_VARIABLE: &str = "GNOBLIN_DEVKIT_LINK_FD";

/// The largest message either side sends, in bytes.
pub const MAX_MESSAGE: usize = 4096;

/// The most damage rectangles a frame states; a frame with more states its whole extent.
pub const MAX_DAMAGE: usize = 64;

/// The most format and modifier pairs a hello states.
pub const MAX_FORMATS: usize = 256;

/// A connected pair of link sockets, both close-on-exec: the devkit's end and the session's.
///
/// # Errors
///
/// The error of `socketpair(2)`.
pub fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    Ok(rustix::net::socketpair(
        rustix::net::AddressFamily::UNIX,
        rustix::net::SocketType::SEQPACKET,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )?)
}

/// How a frame's pixels reach the devkit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buffer {
    /// A dmabuf of one plane: its DRM format, modifier, offset and stride.
    Gpu {
        /// The DRM fourcc.
        fourcc: u32,
        /// The DRM format modifier.
        modifier: u64,
        /// Where the plane starts, in bytes.
        offset: u32,
        /// The bytes from one row to the next.
        stride: u32,
        /// Whether a sync file comes beside the dmabuf, as the frame's second descriptor, that signals once the session's
        /// copy into the buffer is complete: the devkit waits on it before it reads the buffer. Sent only to a devkit that
        /// said it waits on fences ([`ToSession::Hello`]); an unfenced buffer is complete when the frame is sent.
        fenced: bool,
    },
    /// A memory file whose bytes are the rows, red, green, blue and alpha, from offset zero.
    Memory {
        /// The bytes from one row to the next.
        stride: u32,
    },
}

/// One output's frame. Its descriptor travels beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The output's connector name, which the IPC names it by too.
    pub connector: String,
    /// The frame's number on this link, which [`ToSession::Shown`] answers.
    pub sequence: u64,
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
    /// How the pixels are held.
    pub buffer: Buffer,
    /// What changed since the output's last frame, in the output's logical coordinates (`x`, `y`, `width`, `height`).
    pub damage: Vec<[i32; 4]>,
}

/// What the session sends the devkit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToDevkit {
    /// A compositor took the link: the devkit says its hello and sends its keymap.
    Hello,
    /// An output's frame, with its descriptor.
    Frame(Frame),
}

/// Where a touch point is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    /// It went down.
    Down,
    /// It moved.
    Motion,
    /// It was lifted.
    Up,
}

/// What the devkit sends the session.
#[derive(Clone, Debug, PartialEq)]
pub enum ToSession {
    /// The link is up: the GPU buffer formats the devkit imports, as DRM fourcc and modifier pairs (none: frames come in
    /// memory files), and whether it waits on a GPU frame's fence before reading it ([`Buffer::Gpu`]'s `fenced`).
    Hello {
        /// The pairs.
        formats: Vec<(u32, u64)>,
        /// Whether the devkit waits on fences. A hello that does not say reads as `false`.
        waits_on_fence: bool,
    },
    /// The frame `sequence` of output `connector` is shown: its buffer is the session's again, and the output's next
    /// frame may come.
    Shown {
        /// The output.
        connector: String,
        /// The frame.
        sequence: u64,
    },
    /// The GPU buffer of frame `sequence` could not be imported: the output's frames come in memory files from now on.
    Refused {
        /// The output.
        connector: String,
        /// The frame.
        sequence: u64,
    },
    /// The keyboard's `xkb_v1` keymap is in the memory file beside this message, `size` bytes long.
    Keymap {
        /// Its length in bytes.
        size: u32,
    },
    /// The evdev key `code` was pressed or released.
    Key {
        /// The code.
        code: u32,
        /// Whether it is held now.
        pressed: bool,
    },
    /// The keyboard's modifier and layout state, in the keymap's masks.
    Modifiers {
        /// Held down.
        depressed: u32,
        /// Latched for the next key.
        latched: u32,
        /// Locked on.
        locked: u32,
        /// The layout group.
        group: u32,
    },
    /// The pointer is at `(x, y)` in output `connector`'s logical coordinates.
    Motion {
        /// The output.
        connector: String,
        /// Across.
        x: f64,
        /// Down.
        y: f64,
    },
    /// The pointer left every output.
    Leave,
    /// The evdev button `code` was pressed or released.
    Button {
        /// The code.
        code: u32,
        /// Whether it is held now.
        pressed: bool,
    },
    /// A scroll, in 120ths of a wheel step, positive right and down.
    Axis {
        /// Across.
        horizontal: i32,
        /// Down.
        vertical: i32,
    },
    /// The touch point moved through `phase` at `(x, y)` in output `connector`'s logical coordinates.
    Touch {
        /// The output.
        connector: String,
        /// Down, motion or up.
        phase: TouchPhase,
        /// Across.
        x: f64,
        /// Down.
        y: f64,
    },
    /// The refresh rate of the host monitor the window of output `connector` is on, in millihertz (zero: the devkit does
    /// not know). Sent when the window is first shown and again when the rate or the monitor changes: the session
    /// states this rate on the output, so clients pace against the screen the picture is shown on.
    Refresh {
        /// The output.
        connector: String,
        /// The rate.
        refresh_mhz: u32,
    },
    /// The host showed frame `sequence` of output `connector`: when, and on what refresh, as the host's own presentation
    /// feedback says. Sent after [`ToSession::Shown`], once the host has shown the picture the frame was uploaded to.
    /// A devkit that sends it for one frame sends it for every frame after, in order.
    Presented {
        /// The output.
        connector: String,
        /// The frame.
        sequence: u64,
        /// When the host showed it, in nanoseconds on `CLOCK_MONOTONIC`; zero when the host gave no time (the frame was
        /// shown, and the session reads its own clock).
        time_ns: u64,
        /// The refresh period of the host monitor that showed it, in nanoseconds; zero when the host states none.
        refresh_ns: u32,
        /// Whether the host showed it at a vertical blank.
        vsync: bool,
        /// Whether `time_ns` is the display's own clock.
        hardware: bool,
    },
}

/// A message that could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The message ended before its fields did, or a text is not UTF-8.
    Malformed,
    /// A kind this build does not know: skip it.
    Unknown(u8),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed => write!(formatter, "a devkit link message is cut short or malformed"),
            Self::Unknown(kind) => write!(formatter, "a devkit link message of unknown kind {kind}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// The kind bytes.
mod kind {
    pub const FRAME: u8 = 1;
    pub const SESSION_HELLO: u8 = 2;
    pub const HELLO: u8 = 1;
    pub const SHOWN: u8 = 2;
    pub const REFUSED: u8 = 3;
    pub const KEYMAP: u8 = 4;
    pub const KEY: u8 = 5;
    pub const MODIFIERS: u8 = 6;
    pub const MOTION: u8 = 7;
    pub const LEAVE: u8 = 8;
    pub const BUTTON: u8 = 9;
    pub const AXIS: u8 = 10;
    pub const TOUCH: u8 = 11;
    pub const REFRESH: u8 = 12;
    pub const PRESENTED: u8 = 13;
}

/// The buffer kinds of a frame.
const GPU: u8 = 1;
const MEMORY: u8 = 2;

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn i32(&mut self, value: i32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn f64(&mut self, value: f64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }
    /// A text of at most `u16::MAX` bytes; a longer one is cut at a character boundary.
    fn text(&mut self, value: &str) {
        let mut end = value.len().min(usize::from(u16::MAX));
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        self.0
            .extend_from_slice(&u16::try_from(end).unwrap_or(u16::MAX).to_le_bytes());
        self.0.extend_from_slice(&value.as_bytes()[..end]);
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let (head, rest) = self.0.split_first_chunk::<N>().ok_or(DecodeError::Malformed)?;
        self.0 = rest;
        Ok(*head)
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn i32(&mut self) -> Result<i32, DecodeError> {
        Ok(i32::from_le_bytes(self.take()?))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.take()?))
    }
    fn f64(&mut self) -> Result<f64, DecodeError> {
        Ok(f64::from_le_bytes(self.take()?))
    }
    fn bool(&mut self) -> Result<bool, DecodeError> {
        Ok(self.u8()? != 0)
    }
    fn text(&mut self) -> Result<String, DecodeError> {
        let length = usize::from(u16::from_le_bytes(self.take()?));
        if self.0.len() < length {
            return Err(DecodeError::Malformed);
        }
        let (text, rest) = self.0.split_at(length);
        self.0 = rest;
        String::from_utf8(text.to_vec()).map_err(|_| DecodeError::Malformed)
    }
}

impl ToDevkit {
    /// The message's bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer::default();
        match self {
            Self::Hello => out.u8(kind::SESSION_HELLO),
            Self::Frame(frame) => {
                out.u8(kind::FRAME);
                out.text(&frame.connector);
                out.u64(frame.sequence);
                out.u32(frame.width);
                out.u32(frame.height);
                match frame.buffer {
                    Buffer::Gpu {
                        fourcc,
                        modifier,
                        offset,
                        stride,
                        fenced,
                    } => {
                        out.u8(GPU);
                        out.u32(fourcc);
                        out.u64(modifier);
                        out.u32(offset);
                        out.u32(stride);
                        out.u8(u8::from(fenced));
                    }
                    Buffer::Memory { stride } => {
                        out.u8(MEMORY);
                        out.u32(stride);
                    }
                }
                // More rectangles than a message carries are the whole frame.
                let whole = [[0, 0, i32::MAX, i32::MAX]];
                let damage: &[[i32; 4]] = if frame.damage.len() > MAX_DAMAGE {
                    &whole
                } else {
                    &frame.damage
                };
                out.u32(u32::try_from(damage.len()).unwrap_or(0));
                for rect in damage {
                    for value in rect {
                        out.i32(*value);
                    }
                }
            }
        }
        out.0
    }

    /// The message `bytes` hold.
    ///
    /// # Errors
    ///
    /// [`DecodeError`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut input = Reader(bytes);
        match input.u8()? {
            kind::FRAME => {
                let connector = input.text()?;
                let sequence = input.u64()?;
                let width = input.u32()?;
                let height = input.u32()?;
                let buffer = match input.u8()? {
                    GPU => Buffer::Gpu {
                        fourcc: input.u32()?,
                        modifier: input.u64()?,
                        offset: input.u32()?,
                        stride: input.u32()?,
                        fenced: input.bool()?,
                    },
                    MEMORY => Buffer::Memory { stride: input.u32()? },
                    _ => return Err(DecodeError::Malformed),
                };
                let count = usize::try_from(input.u32()?).map_err(|_| DecodeError::Malformed)?;
                if count > MAX_DAMAGE {
                    return Err(DecodeError::Malformed);
                }
                let mut damage = Vec::with_capacity(count);
                for _ in 0..count {
                    damage.push([input.i32()?, input.i32()?, input.i32()?, input.i32()?]);
                }
                Ok(Self::Frame(Frame {
                    connector,
                    sequence,
                    width,
                    height,
                    buffer,
                    damage,
                }))
            }
            kind::SESSION_HELLO => Ok(Self::Hello),
            other => Err(DecodeError::Unknown(other)),
        }
    }
}

impl ToSession {
    /// The message's bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer::default();
        match self {
            Self::Hello {
                formats,
                waits_on_fence,
            } => {
                out.u8(kind::HELLO);
                let formats = &formats[..formats.len().min(MAX_FORMATS)];
                out.u32(u32::try_from(formats.len()).unwrap_or(0));
                for (fourcc, modifier) in formats {
                    out.u32(*fourcc);
                    out.u64(*modifier);
                }
                out.u8(u8::from(*waits_on_fence));
            }
            Self::Shown { connector, sequence } | Self::Refused { connector, sequence } => {
                out.u8(if matches!(self, Self::Shown { .. }) {
                    kind::SHOWN
                } else {
                    kind::REFUSED
                });
                out.text(connector);
                out.u64(*sequence);
            }
            Self::Keymap { size } => {
                out.u8(kind::KEYMAP);
                out.u32(*size);
            }
            Self::Key { code, pressed } | Self::Button { code, pressed } => {
                out.u8(if matches!(self, Self::Key { .. }) {
                    kind::KEY
                } else {
                    kind::BUTTON
                });
                out.u32(*code);
                out.bool(*pressed);
            }
            Self::Modifiers {
                depressed,
                latched,
                locked,
                group,
            } => {
                out.u8(kind::MODIFIERS);
                for value in [depressed, latched, locked, group] {
                    out.u32(*value);
                }
            }
            Self::Motion { connector, x, y } => {
                out.u8(kind::MOTION);
                out.text(connector);
                out.f64(*x);
                out.f64(*y);
            }
            Self::Leave => out.u8(kind::LEAVE),
            Self::Axis { horizontal, vertical } => {
                out.u8(kind::AXIS);
                out.i32(*horizontal);
                out.i32(*vertical);
            }
            Self::Touch { connector, phase, x, y } => {
                out.u8(kind::TOUCH);
                out.text(connector);
                out.u8(match phase {
                    TouchPhase::Down => 0,
                    TouchPhase::Motion => 1,
                    TouchPhase::Up => 2,
                });
                out.f64(*x);
                out.f64(*y);
            }
            Self::Refresh { connector, refresh_mhz } => {
                out.u8(kind::REFRESH);
                out.text(connector);
                out.u32(*refresh_mhz);
            }
            Self::Presented {
                connector,
                sequence,
                time_ns,
                refresh_ns,
                vsync,
                hardware,
            } => {
                out.u8(kind::PRESENTED);
                out.text(connector);
                out.u64(*sequence);
                out.u64(*time_ns);
                out.u32(*refresh_ns);
                out.bool(*vsync);
                out.bool(*hardware);
            }
        }
        out.0
    }

    /// The message `bytes` hold.
    ///
    /// # Errors
    ///
    /// [`DecodeError`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut input = Reader(bytes);
        Ok(match input.u8()? {
            kind::HELLO => {
                let count = usize::try_from(input.u32()?).map_err(|_| DecodeError::Malformed)?;
                if count > MAX_FORMATS {
                    return Err(DecodeError::Malformed);
                }
                let mut formats = Vec::with_capacity(count);
                for _ in 0..count {
                    formats.push((input.u32()?, input.u64()?));
                }
                // A devkit from before fences says nothing more.
                let waits_on_fence = !input.0.is_empty() && input.bool()?;
                Self::Hello {
                    formats,
                    waits_on_fence,
                }
            }
            kind::SHOWN => Self::Shown {
                connector: input.text()?,
                sequence: input.u64()?,
            },
            kind::REFUSED => Self::Refused {
                connector: input.text()?,
                sequence: input.u64()?,
            },
            kind::KEYMAP => Self::Keymap { size: input.u32()? },
            kind::KEY => Self::Key {
                code: input.u32()?,
                pressed: input.bool()?,
            },
            kind::BUTTON => Self::Button {
                code: input.u32()?,
                pressed: input.bool()?,
            },
            kind::MODIFIERS => Self::Modifiers {
                depressed: input.u32()?,
                latched: input.u32()?,
                locked: input.u32()?,
                group: input.u32()?,
            },
            kind::MOTION => Self::Motion {
                connector: input.text()?,
                x: input.f64()?,
                y: input.f64()?,
            },
            kind::LEAVE => Self::Leave,
            kind::AXIS => Self::Axis {
                horizontal: input.i32()?,
                vertical: input.i32()?,
            },
            kind::TOUCH => Self::Touch {
                connector: input.text()?,
                phase: match input.u8()? {
                    0 => TouchPhase::Down,
                    1 => TouchPhase::Motion,
                    2 => TouchPhase::Up,
                    _ => return Err(DecodeError::Malformed),
                },
                x: input.f64()?,
                y: input.f64()?,
            },
            kind::REFRESH => Self::Refresh {
                connector: input.text()?,
                refresh_mhz: input.u32()?,
            },
            kind::PRESENTED => Self::Presented {
                connector: input.text()?,
                sequence: input.u64()?,
                time_ns: input.u64()?,
                refresh_ns: input.u32()?,
                vsync: input.bool()?,
                hardware: input.bool()?,
            },
            other => return Err(DecodeError::Unknown(other)),
        })
    }
}

/// Sends one message, with `fd` beside it when there is one. The socket's mode decides whether this blocks; a link
/// socket whose peer reads nothing fills, and a non-blocking one then answers `WouldBlock`.
///
/// # Errors
///
/// The error of `sendmsg(2)`; `WriteZero` for a message the kernel took only part of.
pub fn send(socket: impl AsFd, message: &[u8], fd: Option<BorrowedFd<'_>>) -> io::Result<()> {
    match fd {
        Some(fd) => send_with(socket, message, &[fd]),
        None => send_with(socket, message, &[]),
    }
}

/// [`send`] with up to two descriptors beside the message, in order: a fenced GPU frame's dmabuf and its sync file.
///
/// # Errors
///
/// As [`send`], and an error for more than two descriptors.
pub fn send_with(socket: impl AsFd, message: &[u8], descriptors: &[BorrowedFd<'_>]) -> io::Result<()> {
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(2))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    if !descriptors.is_empty() && !ancillary.push(SendAncillaryMessage::ScmRights(descriptors)) {
        return Err(io::Error::other("the descriptors did not fit their control buffer"));
    }
    let sent = sendmsg(socket, &[IoSlice::new(message)], &mut ancillary, SendFlags::NOSIGNAL)?;
    if sent == message.len() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "a link message was only partly sent",
        ))
    }
}

/// One received message: its bytes (in the caller's buffer) and the descriptors that came with it.
#[derive(Debug)]
pub struct Received {
    /// How many bytes of the buffer the message filled.
    pub length: usize,
    /// The descriptor beside it, close-on-exec.
    pub fd: Option<OwnedFd>,
    /// The second descriptor beside it, close-on-exec: the sync file of a fenced GPU frame ([`Buffer::Gpu`]).
    pub fence: Option<OwnedFd>,
}

/// Receives the next message into `buffer`. `Ok(None)` is the end of the link: the other side closed it. A message
/// longer than the buffer is an `InvalidData` error, and the link stays usable.
///
/// # Errors
///
/// The error of `recvmsg(2)` (`WouldBlock` on a non-blocking socket with nothing waiting), or `InvalidData`.
pub fn receive(socket: impl AsFd, buffer: &mut [u8; MAX_MESSAGE]) -> io::Result<Option<Received>> {
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(2))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let received = recvmsg(
        socket,
        &mut [IoSliceMut::new(buffer)],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let mut fd: Option<OwnedFd> = None;
    let mut fence: Option<OwnedFd> = None;
    for message in ancillary.drain() {
        if let RecvAncillaryMessage::ScmRights(descriptors) = message {
            for descriptor in descriptors {
                // A third descriptor is not part of the contract: it closes as it drops.
                if fd.is_none() {
                    fd = Some(descriptor);
                } else if fence.is_none() {
                    fence = Some(descriptor);
                }
            }
        }
    }
    if received.bytes == 0 && fd.is_none() {
        return Ok(None);
    }
    if received.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a devkit link message was longer than its reader takes",
        ));
    }
    Ok(Some(Received {
        length: received.bytes,
        fd,
        fence,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_message_reads_back_as_it_was_written() {
        let frames = [
            ToDevkit::Frame(Frame {
                connector: "HEADLESS-1".to_owned(),
                sequence: 7,
                width: 1280,
                height: 800,
                buffer: Buffer::Gpu {
                    fourcc: u32::from_le_bytes(*b"XR24"),
                    modifier: 0x0100_0000_0000_0001,
                    offset: 0,
                    stride: 5120,
                    fenced: true,
                },
                damage: vec![[0, 0, 10, 20], [-5, 3, 100, 1]],
            }),
            ToDevkit::Frame(Frame {
                connector: "HEADLESS-2".to_owned(),
                sequence: u64::MAX,
                width: 1,
                height: 1,
                buffer: Buffer::Memory { stride: 4 },
                damage: Vec::new(),
            }),
        ];
        for message in frames {
            assert_eq!(ToDevkit::decode(&message.encode()), Ok(message.clone()));
        }
        let output = "HEADLESS-1".to_owned();
        let inputs = [
            ToSession::Hello {
                formats: vec![(1, 0), (2, u64::MAX)],
                waits_on_fence: true,
            },
            ToSession::Hello {
                formats: Vec::new(),
                waits_on_fence: false,
            },
            ToSession::Shown {
                connector: output.clone(),
                sequence: 3,
            },
            ToSession::Refused {
                connector: output.clone(),
                sequence: 4,
            },
            ToSession::Keymap { size: 60_000 },
            ToSession::Key {
                code: 125,
                pressed: true,
            },
            ToSession::Modifiers {
                depressed: 1,
                latched: 2,
                locked: 3,
                group: 4,
            },
            ToSession::Motion {
                connector: output.clone(),
                x: 10.5,
                y: -1.0,
            },
            ToSession::Leave,
            ToSession::Button {
                code: 0x110,
                pressed: false,
            },
            ToSession::Axis {
                horizontal: -120,
                vertical: 60,
            },
            ToSession::Touch {
                connector: output,
                phase: TouchPhase::Up,
                x: 1.0,
                y: 2.0,
            },
            ToSession::Refresh {
                connector: "HEADLESS-1".to_owned(),
                refresh_mhz: 143_981,
            },
            ToSession::Presented {
                connector: "HEADLESS-1".to_owned(),
                sequence: 12,
                time_ns: 1_234_567_890_123,
                refresh_ns: 6_944_444,
                vsync: true,
                hardware: false,
            },
        ];
        for message in inputs {
            assert_eq!(ToSession::decode(&message.encode()), Ok(message.clone()));
        }
    }

    #[test]
    fn a_short_message_is_malformed_and_an_unknown_kind_is_named() {
        let bytes = ToSession::Key {
            code: 30,
            pressed: true,
        }
        .encode();
        assert_eq!(ToSession::decode(&bytes[..3]), Err(DecodeError::Malformed));
        assert_eq!(ToSession::decode(&[200]), Err(DecodeError::Unknown(200)));
        assert_eq!(ToDevkit::decode(&[]), Err(DecodeError::Malformed));
    }

    #[test]
    fn more_damage_than_a_message_carries_is_the_whole_frame() {
        let frame = Frame {
            connector: "HEADLESS-1".to_owned(),
            sequence: 1,
            width: 8,
            height: 8,
            buffer: Buffer::Memory { stride: 32 },
            damage: vec![[0, 0, 1, 1]; MAX_DAMAGE + 1],
        };
        let ToDevkit::Frame(read) = ToDevkit::decode(&ToDevkit::Frame(frame).encode()).expect("a frame") else {
            unreachable!()
        };
        assert_eq!(read.damage, vec![[0, 0, i32::MAX, i32::MAX]]);
    }

    #[test]
    fn a_message_and_its_descriptor_cross_the_pair_and_a_closed_end_is_the_end() {
        let (devkit, session) = pair().expect("a pair");
        // Any descriptor serves; the session's keymap is a memory file.
        let (memory, _other) = std::os::unix::net::UnixStream::pair().expect("a descriptor to send");
        let message = ToSession::Keymap { size: 9 }.encode();
        send(&devkit, &message, Some(memory.as_fd())).expect("sent");
        send(&devkit, &ToSession::Leave.encode(), None).expect("sent");
        let mut buffer = [0u8; MAX_MESSAGE];
        let first = receive(&session, &mut buffer).expect("read").expect("a message");
        assert_eq!(
            ToSession::decode(&buffer[..first.length]),
            Ok(ToSession::Keymap { size: 9 })
        );
        assert!(first.fd.is_some(), "the memory file came beside it");
        let second = receive(&session, &mut buffer).expect("read").expect("a message");
        assert_eq!(ToSession::decode(&buffer[..second.length]), Ok(ToSession::Leave));
        assert!(second.fd.is_none());
        drop(devkit);
        assert!(
            receive(&session, &mut buffer).expect("read").is_none(),
            "the end of the link"
        );
    }

    #[test]
    fn a_fenced_frame_carries_its_sync_file_as_the_second_descriptor() {
        let (session, devkit) = pair().expect("a pair");
        let (dmabuf, _a) = std::os::unix::net::UnixStream::pair().expect("a stand-in dmabuf");
        let (fence, _b) = std::os::unix::net::UnixStream::pair().expect("a stand-in sync file");
        send_with(&session, &ToDevkit::Hello.encode(), &[dmabuf.as_fd(), fence.as_fd()]).expect("sent");
        let mut buffer = [0u8; MAX_MESSAGE];
        let received = receive(&devkit, &mut buffer).expect("read").expect("a message");
        assert!(received.fd.is_some() && received.fence.is_some(), "{received:?}");
    }

    #[test]
    fn a_hello_that_says_nothing_of_fences_does_not_wait_on_them() {
        let mut bytes = ToSession::Hello {
            formats: vec![(1, 0)],
            waits_on_fence: true,
        }
        .encode();
        bytes.pop();
        assert_eq!(
            ToSession::decode(&bytes),
            Ok(ToSession::Hello {
                formats: vec![(1, 0)],
                waits_on_fence: false,
            })
        );
    }
}
