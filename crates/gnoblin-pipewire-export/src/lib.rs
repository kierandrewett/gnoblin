//! PipeWire video streams for capture sessions the table has granted.
//!
//! A portal ScreenCast client reads a PipeWire node. That node exists only for a session the
//! capture table holds with its consent grant ([`CaptureStream::Granted`]) and that has not
//! stopped. Three rules follow, and each has a failure-mode test in `tests.rs`:
//!
//! - **No grant, no stream.** [`PipewireExport::start`] refuses a session without a grant before
//!   it connects to PipeWire, so no stream is created and no node id exists.
//! - **A node id is the owner's.** [`PipewireExport::node_id`] answers only the connection that
//!   opened the session; any other caller is refused.
//! - **The stream ends with its authority.** When the owner disconnects, the session is stopped
//!   (by the lock embargo or a target going away), or it is closed, the next
//!   [`PipewireExport::pump`] drops the stream and its node. The lock is applied to every stream on
//!   every pump ([`Table::enforce`]), so a stream nobody reads is cut too.
//!
//! Frames are pulled from the same [`Table`] rules the capture protocols use, so a stream is
//! paced and refused by the same code, and a refused frame carries no pixels.
//!
//! - **What a secure mark or the lock guarantees.** The producer fills each buffer from the picture the compositor
//!   holds and runs the stream's cycle at once, so no buffer waits on its side across a mark. A buffer filled after
//!   the mark carries no window pixels. A cast whose target gains secure content (a View or a window the mark reaches,
//!   or an output whose rectangle a secure node overlaps) is stopped before the frame's replies are sent, so the mark
//!   is acknowledged only after that stream has been disconnected and the daemon synced. A frame a consumer already
//!   took is the consumer's own: the producer cannot recall it, so the guarantee does not reach it. The tests are
//!   `a_mark_ends_the_cast_and_nothing_with_the_window_arrives_after_the_acknowledgement` and
//!   `no_buffer_queued_before_the_lock_is_delivered_after_it_on_a_real_cast` in `gnoblin-wayland`'s
//!   `tests/view_capture_e2e.rs`, on a real daemon.
//!
//! A stream of a [`Target::View`] or a [`Target::Window`] is that target at the size it is drawn at: when the size
//! changes the format is offered again at the new size, the table's session takes the new shape, and the consumer
//! is renegotiated. An output's stream keeps the shape it started with. A frame carries only the pixels of the
//! target's own rectangle, so a window that shrank below the size the stream negotiated is not padded with the
//! desktop around it: what lies outside the window is black until the renegotiation lands.
//!
//! A stream is paced by the frames its target is drawn in, not by a clock of its own. The source says which picture it
//! holds for a target ([`PlaneSource::drawn_at`]); a pump fills a buffer only when that picture is not the one the
//! stream sent last, and at most once per refresh interval of the rate the stream was started with (the output's
//! refresh). A session that draws faster than its output refreshes is not cast faster, and a still session sends
//! nothing. A picture that came before the interval was up is sent once it is: [`PipewireExport::next_due`] tells the
//! caller when to pump again, and [`PipewireExport::due_targets`] which targets want a picture on this pump, so a
//! caller that reads its pictures back from a GPU reads only those.
//!
//! A picture goes only into a buffer of the format the daemon fixed last, and only once that format is the one the
//! stream offered: while a renegotiation is under way the buffers the stream holds are of the size before, and a
//! picture put in one reaches the consumer as a frame of the old size or not at all, so it is not counted as sent. A
//! format the daemon fixes again (a consumer that linked, or one that took the new size) makes the stream's last picture
//! unsent. What the daemon sends arrives on the connection's descriptor ([`PipewireExport::events_fd`]): a caller that
//! watches it and calls [`PipewireExport::dispatch`] when it turns readable, then pumps, sends the picture as soon as
//! the format lands, without polling for it.
//!
//! The first frame a consumer is sent after it linked, took a new format or resumed is sent once more on the next
//! interval. The daemon can drop that first buffer before the consumer's node runs in the graph, and a still target
//! draws no next picture that would make up for it: the consumer would wait for a frame that never comes.
//!
//! A stream of an output may also offer GPU buffers ([`CastBuffers`]): dmabufs the caller allocated, which it fills on
//! the GPU ([`PlaneSource::copy_into_buffer`]), so a frame costs no read-back, no copy on the CPU and no upload in a
//! consumer that imports the buffer. The stream offers its format twice, first with the buffers' modifier and then
//! without one, and the consumer's own formats decide: one that names the modifier is handed the dmabufs, any other
//! the shared memory every consumer reads. Such a stream allocates its buffers itself (`buffers.rs`): the dmabufs, or a
//! memfd per buffer for a consumer that took shared memory. A View or a window changes size with its target, so its
//! stream offers shared memory alone.
//!
//! The `testing` feature (and this crate's own tests) compile `testing.rs`: a private daemon, a second
//! client that watches it, and a consumer that reads a node's frames.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt::Display;
use std::io::Cursor;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use gnoblin_capture::{BufferId, CaptureOutcome, CaptureSource, Copied, Format, PixelFormat, SessionId, Table, Target};
use gnoblin_lock::{Capture, CaptureStream};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{ClientId, Rect, Size, Tick};
use pipewire::context::ContextRc;
use pipewire::core::CoreRc;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;
use pipewire::spa;
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::deserialize::PodDeserializer;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{Object, Pod, Property, PropertyFlags, Value};
use pipewire::spa::utils::{Direction, Fraction, Rectangle, SpaTypes};
use pipewire::stream::{StreamFlags, StreamListener, StreamRc, StreamState};

mod buffers;

/// The refresh a stream is paced at when its caller names none it can trust (a refresh of zero): 60 Hz.
pub const DEFAULT_REFRESH_MHZ: u32 = 60_000;
/// How many PipeWire buffers the stream offers. Each holds one frame.
const BUFFER_COUNT: usize = 4;
/// How long a new stream may take to appear in the daemon before the start fails.
const START_DEADLINE: Duration = Duration::from_secs(5);
/// The one buffer id a stream uses. A stream holds one buffer at a time.
const BUFFER: u64 = 1;

/// Why a PipeWire stream was not started, or why a node id was not given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    /// The session is not in the table.
    Unknown,
    /// The session holds no consent grant, so no stream may exist for it.
    NotGranted,
    /// The session has stopped and cannot be exported.
    Stopped,
    /// The caller did not open the session, so it may not read the node id.
    NotOwner,
    /// The session has no stream.
    NotExported,
    /// PipeWire could not be reached or refused the stream.
    Pipewire(String),
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown => formatter.write_str("the capture session is unknown"),
            Self::NotGranted => formatter.write_str("the capture session holds no consent grant"),
            Self::Stopped => formatter.write_str("the capture session has stopped"),
            Self::NotOwner => formatter.write_str("the caller does not own the capture session"),
            Self::NotExported => formatter.write_str("the capture session has no PipeWire stream"),
            Self::Pipewire(message) => write!(formatter, "PipeWire: {message}"),
        }
    }
}

/// Where a PipeWire frame's pixels come from. The compositor implements it over the same
/// targets the capture protocols copy from, so a stream and a screencopy agree on pixels.
pub trait PlaneSource {
    /// What `target` covers now, or [`None`] when it is gone.
    fn bounds(&self, target: Target) -> Option<Rect>;

    /// The tick of the newest picture of `target`: a stream sends a frame only when this is not the picture it sent
    /// last. [`None`] when the source cannot say, and then every pump the stream's rate allows sends one.
    fn drawn_at(&self, _target: Target) -> Option<Tick> {
        None
    }

    /// Writes `region` of `target` into `plane`, laid out as `format` describes.
    fn copy_into(&mut self, target: Target, region: Rect, format: Format, plane: &mut [u8]) -> Copied;

    /// Copies `region` of `target` into the GPU buffer `buffer` of `session`'s stream (an index into the
    /// [`CastBuffers`] it was started with), on the GPU. A source that gave no GPU buffers has nothing to copy.
    fn copy_into_buffer(&mut self, _session: SessionId, _target: Target, _region: Rect, _buffer: usize) -> Copied {
        Copied::Nothing
    }
}

/// One plane of a dmabuf the caller allocated for a stream ([`CastBuffers`]).
#[derive(Debug)]
pub struct CastBuffer {
    /// The dmabuf. The stream hands its consumer this fd and keeps it open while the stream lives.
    pub fd: OwnedFd,
    /// Where the plane starts in the dmabuf, in bytes.
    pub offset: u32,
    /// The bytes from one row's start to the next.
    pub stride: u32,
}

/// The GPU buffers a stream of an output may hand its consumer instead of shared memory: dmabufs of the output's size
/// and the session's pixel layout, all of one `modifier`, which the caller fills ([`PlaneSource::copy_into_buffer`]).
#[derive(Debug)]
pub struct CastBuffers {
    /// The DRM format modifier of every buffer.
    pub modifier: u64,
    /// The buffers, at most one in a consumer's hands at a time per frame it holds.
    pub buffers: Vec<CastBuffer>,
}

/// What a stream that offers GPU buffers shares with its `add_buffer` and `remove_buffer` callbacks.
#[derive(Debug)]
struct GpuBuffers {
    /// The caller's buffers.
    cast: CastBuffers,
    /// Which of them a buffer of the stream holds now.
    taken: RefCell<Vec<bool>>,
    /// The memfds of the shared-memory buffers the stream made for a consumer that took shared memory.
    memfds: RefCell<Vec<buffers::Memfd>>,
}

/// Adapts a [`PlaneSource`] and one GPU buffer to the [`CaptureSource`] the table copies through.
struct GpuPlane<'a> {
    source: &'a mut dyn PlaneSource,
    session: SessionId,
    buffer: usize,
}

impl CaptureSource for GpuPlane<'_> {
    fn bounds(&self, target: Target) -> Option<Rect> {
        self.source.bounds(target)
    }

    fn copy(&mut self, target: Target, region: Rect, _format: Format) -> Copied {
        self.source.copy_into_buffer(self.session, target, region, self.buffer)
    }
}

/// Adapts a [`PlaneSource`] and one buffer's plane to the [`CaptureSource`] the table copies
/// through.
struct Plane<'a> {
    source: &'a mut dyn PlaneSource,
    plane: &'a mut [u8],
}

impl CaptureSource for Plane<'_> {
    fn bounds(&self, target: Target) -> Option<Rect> {
        self.source.bounds(target)
    }

    fn copy(&mut self, target: Target, region: Rect, format: Format) -> Copied {
        self.source.copy_into(target, region, format, self.plane)
    }
}

/// Writes `region` of `image` into `plane` as the packed 32-bit layout `format` names, from the
/// plane's top-left corner. A pixel the image does not hold, or that lies past the extent of `region` (the target is
/// smaller than the format the stream negotiated), is written black, so no byte of an earlier frame survives into a
/// later one and no pixel the target does not own is copied.
///
/// It runs once per cast frame over every pixel of the stream, so it works a row at a time: the run of each row the
/// image holds is one slice of the image's row, swapped from RGBA to the stream's BGRA as whole words, and the rest of
/// the row is filled black.
pub fn write_region(image: &Image, region: Rect, format: Format, plane: &mut [u8]) -> Copied {
    let Some(length) = format.bytes() else {
        return Copied::Nothing;
    };
    if plane.len() < length {
        return Copied::Nothing;
    }
    let stride = format.stride() as usize;
    let size = format.size();
    let row_bytes = size.width as usize * BYTES_PER_PIXEL;
    // BGRx carries no alpha: its fourth byte is written opaque, as the stream's black is.
    let alpha = match format.pixel() {
        PixelFormat::Argb8888 => 0,
        PixelFormat::Xrgb8888 => 0xff00_0000_u32,
    };
    let black = alpha.to_le_bytes();
    let image_size = image.size();
    // The columns of the plane that read the image: inside the region, and inside the image once offset by it.
    let x = i64::from(region.x);
    let first = (-x).clamp(0, i64::from(size.width)) as usize;
    let last = (i64::from(image_size.width) - x)
        .min(i64::from(region.width))
        .clamp(first as i64, i64::from(size.width)) as usize;
    for row in 0..size.height as usize {
        let Some(line) = plane.get_mut(row * stride..row * stride + row_bytes) else {
            return Copied::Nothing;
        };
        let (pixels, _) = line.as_chunks_mut::<BYTES_PER_PIXEL>();
        let y = i64::from(region.y) + row as i64;
        // A row past the region or outside the image, or a region wholly beside the image, reads nothing of it.
        let reads = last > first && row < region.height as usize && (0..i64::from(image_size.height)).contains(&y);
        let source = reads
            .then(|| {
                let start = y as usize * image.stride() + (x + first as i64) as usize * BYTES_PER_PIXEL;
                image.data().get(start..start + (last - first) * BYTES_PER_PIXEL)
            })
            .flatten();
        let Some(source) = source else {
            pixels.fill(black);
            continue;
        };
        let (before, rest) = pixels.split_at_mut(first);
        let (run, after) = rest.split_at_mut(last - first);
        before.fill(black);
        after.fill(black);
        for (slot, rgba) in run.iter_mut().zip(source.as_chunks::<BYTES_PER_PIXEL>().0) {
            // The image is RGBA and the stream layouts are BGRA and BGRx: red and blue change places.
            let word = u32::from_le_bytes(*rgba);
            let swapped = (word & 0xff00_ff00) | ((word >> 16) & 0xff) | ((word & 0xff) << 16);
            *slot = (swapped | alpha).to_le_bytes();
        }
    }
    Copied::Copied
}

const BYTES_PER_PIXEL: usize = 4;

/// One PipeWire connection, shared by every stream. The main loop drives the connection.
struct PipewireConnection {
    // Fields drop in declaration order: the core before the context, the context before the loop.
    core: CoreRc,
    _context: ContextRc,
    mainloop: MainLoopRc,
    /// Which connection this is, counting every connection the export opened: a caller that watches the loop's
    /// descriptor tells a new connection from the one it watches by it.
    number: u64,
}

/// Initialises libpipewire once for the process. `pw_init` is not safe to call from two threads at once, so
/// every connection in this crate, and the test helpers, go through this one `Once`.
pub(crate) fn init_pipewire() {
    static INIT: Once = Once::new();
    INIT.call_once(pipewire::init);
}

impl PipewireConnection {
    fn open(socket: Option<&Path>, number: u64) -> Result<Self, ExportError> {
        init_pipewire();
        let mainloop = MainLoopRc::new(None).map_err(pipewire_error)?;
        let context = ContextRc::new(&mainloop, None).map_err(pipewire_error)?;
        let core = match socket {
            Some(path) => {
                let stream = UnixStream::connect(path).map_err(pipewire_error)?;
                context.connect_fd_rc(OwnedFd::from(stream), None)
            }
            None => context.connect_rc(None),
        }
        .map_err(pipewire_error)?;
        Ok(Self {
            core,
            _context: context,
            mainloop,
            number,
        })
    }
}

fn pipewire_error(error: impl Display) -> ExportError {
    ExportError::Pipewire(error.to_string())
}

/// The format the daemon last fixed for a stream, as the stream's listener heard it.
#[derive(Clone, Copy, Debug, Default)]
struct FixedFormat {
    /// The size of the fixed format, or [`None`] while none is fixed (no consumer is linked, or the link was undone).
    size: Option<Size>,
    /// Whether the consumer took the format with the GPU buffers' modifier, so it is handed the dmabufs.
    dmabuf: bool,
    /// How many times the daemon fixed or cleared the format, so a stream sees that its consumer was renegotiated.
    count: u64,
}

/// One granted session's stream.
struct PipewireExportStream {
    /// The session the stream serves. Its grant is checked on every pump.
    session: SessionId,
    /// The format the stream was negotiated in.
    format: Format,
    /// The node the daemon gave the stream.
    node: u32,
    /// The buffer layout the stream answers a format negotiation with. It is replaced when the format changes.
    buffers: Rc<RefCell<Vec<u8>>>,
    /// Answers the daemon's format negotiation with the buffers. Declared before the stream so it drops first.
    _listener: StreamListener<()>,
    /// The stream. Dropping it destroys the node.
    stream: StreamRc,
    /// The rate the stream was started with, in millihertz: what its format advertises.
    refresh_mhz: u32,
    /// The time between two frames at that rate.
    interval: Duration,
    /// The earliest moment the stream may produce its next frame.
    next_frame: Instant,
    /// The picture the stream sent last ([`PlaneSource::drawn_at`]), so the same picture is not sent twice.
    sent: Option<Tick>,
    /// What the daemon last fixed the format to, written by the stream's listener.
    negotiation: Rc<Cell<FixedFormat>>,
    /// The [`FixedFormat::count`] the stream has seen: `sent` counts only under that negotiation.
    negotiations_seen: u64,
    /// Whether the next frame is the first since the consumer was linked, renegotiated or resumed. That frame is sent
    /// again on the next interval: the daemon can drop the first buffer a newly linked consumer is given before the
    /// consumer's node runs in the graph, and a still target draws no next picture to make up for it.
    first_frame: bool,
    /// The GPU buffers the stream offers, with what its buffer callbacks share. Declared after the stream, so the fds
    /// and mappings outlive the buffers that name them.
    gpu: Option<Rc<GpuBuffers>>,
}

impl PipewireExportStream {
    /// Offers the format again when the stream serves a View or a window whose size changed.
    ///
    /// A View is sized by its owner and a window by its user, and what the stream carries is the target at the size
    /// it is drawn, so a View that grew or a window that was dragged larger is not cropped to the size it had when
    /// the stream started. The session takes the new shape, the next negotiation answers with buffers of the new
    /// size, and the consumer hears the format change. At most one renegotiation happens per frame interval, so a
    /// drag costs its consumer no more renegotiations a second than the stream's rate. An output is not followed: its
    /// size is the monitor's. Answers whether the format was offered again.
    fn follow_target_size(&mut self, table: &mut Table, source: &dyn PlaneSource) -> bool {
        let Some(target) = table.get(self.session).map(|entry| entry.target()) else {
            return false;
        };
        if !matches!(target, Target::View(_) | Target::Window(_)) {
            return false;
        }
        let Some(size) = source.bounds(target).map(|bounds| bounds.size()) else {
            return false;
        };
        if size == self.format.size() {
            return false;
        }
        let Some(format) = Format::new(size, size.width.saturating_mul(4), self.format.pixel()) else {
            return false;
        };
        let (Ok(format_bytes), Ok(buffer_bytes)) = (format_pod(format, self.refresh_mhz, None), buffer_pod(format))
        else {
            return false;
        };
        let Some(pod) = Pod::from_bytes(&format_bytes) else {
            return false;
        };
        *self.buffers.borrow_mut() = buffer_bytes;
        if self.stream.update_params(&mut [pod]).is_err() {
            // The daemon did not take the new format: the stream keeps the old one and tries again on the next frame.
            return false;
        }
        table.reformat(self.session, format);
        self.format = format;
        true
    }

    /// The target the stream serves, while its session is in the table.
    fn target(&self, table: &Table) -> Option<Target> {
        table.get(self.session).map(|entry| entry.target())
    }

    /// Whether the source holds a picture of the stream's target that the stream has not sent.
    fn has_new_picture(&self, table: &Table, source: &dyn PlaneSource) -> bool {
        let drawn = self.target(table).and_then(|target| source.drawn_at(target));
        drawn.is_none() || drawn != self.sent
    }

    /// Whether the format the daemon fixed is the one the stream offered last, so a buffer it hands out is of the size
    /// a picture is written at. It is not while no consumer is linked, and not between a renegotiation's offer and its
    /// answer.
    fn format_fixed(&self) -> bool {
        self.negotiation.get().size == Some(self.format.size())
    }

    /// The picture the stream sent last, while the consumer may still hold it: a format the daemon fixed since then
    /// took the buffers it went in.
    fn last_sent(&self) -> Option<Tick> {
        if self.negotiation.get().count == self.negotiations_seen {
            self.sent
        } else {
            None
        }
    }

    /// Produces one frame if the table allows one, the stream's interval is up, the source holds a picture the stream
    /// has not sent, and the stream has a free buffer. Answers whether a frame was sent.
    fn frame(&mut self, table: &mut Table, tick: Tick, capture: Capture, source: &mut dyn PlaneSource) -> bool {
        // The lock ends a stream whether or not anyone is reading it: a stream nobody reads is never asked for a frame,
        // and a frame is where the lock would otherwise be applied.
        if !table.enforce(self.session, capture) {
            return false;
        }
        let now = Instant::now();
        let negotiation = self.negotiation.get();
        if negotiation.count != self.negotiations_seen {
            // The daemon fixed the format again: the buffers it had are gone, and so may be the picture sent in one.
            self.negotiations_seen = negotiation.count;
            self.sent = None;
            self.first_frame = true;
        }
        if now < self.next_frame || !self.has_new_picture(table, source) {
            return false;
        }
        let drawn = self.target(table).and_then(|target| source.drawn_at(target));
        if self.follow_target_size(table, source) {
            // The buffers the stream holds are of the old size until the negotiation lands: the picture goes on the
            // next interval, in a buffer of the new size, and counts as not sent until then.
            self.sent = None;
            self.next_frame = now + self.interval;
            let _ = self.stream.trigger_process();
            return false;
        }
        // A DRIVER stream is its own graph driver, so nothing else schedules it: tick it even while
        // Paused, because a Paused stream never reaches Streaming on its own.
        if self.stream.state() != StreamState::Streaming {
            let _ = self.stream.trigger_process();
            if self.stream.state() != StreamState::Streaming {
                // Whatever the stream sent before it paused, the consumer that resumes it is sent the newest picture.
                self.sent = None;
                self.first_frame = true;
                self.next_frame = now + self.interval;
                return false;
            }
        }
        if !self.format_fixed() {
            // The format the stream offered is not fixed yet, so the buffers it holds are of the size before: the
            // picture waits for the daemon's answer, which arrives on the connection and is not polled for
            // ([`PipewireExport::next_due`] leaves the stream out until then).
            self.sent = None;
            return false;
        }
        let sent = self.fill(table, tick, capture, source);
        if sent {
            // The first frame for a consumer counts as not sent, so the same picture goes once more on the next
            // interval ([`PipewireExportStream::first_frame`]).
            self.sent = if self.first_frame { None } else { drawn };
            self.first_frame = false;
            // The interval counts from when the last frame was due, not when it went, so a session that draws a little
            // slower than the stream's rate is still cast at its own rate; a stream that fell behind does not catch up
            // with a burst.
            self.next_frame = self.next_frame.max(now.checked_sub(self.interval).unwrap_or(now)) + self.interval;
        } else {
            // No free buffer, or the table refused the frame: the picture is tried again on the next interval.
            self.next_frame = now + self.interval;
        }
        // The cycle of this pump runs after the fill, so the buffer just queued is delivered now and not in the next
        // pump: a buffer the producer filled would otherwise wait in the daemon across whatever the compositor does in
        // between (a `secure` mark, the lock), and a consumer would be handed the picture from before it. It is the
        // pump's one cycle: it also gives the consumer's buffers back, so a stalled consumer cannot hold the stream.
        let _ = self.stream.trigger_process();
        sent
    }

    /// Fills one buffer if the table allows a frame and the stream has a free one, and answers whether it holds a
    /// frame. The buffer is queued to the stream when this returns.
    fn fill(&mut self, table: &mut Table, tick: Tick, capture: Capture, source: &mut dyn PlaneSource) -> bool {
        let Ok(claim) = table.request(self.session, BufferId::new(BUFFER), tick) else {
            return false;
        };
        let Some(mut buffer) = self.stream.dequeue_buffer() else {
            table.cancel(claim);
            return false;
        };
        let Some(data) = buffer.datas_mut().first_mut() else {
            table.cancel(claim);
            return false;
        };
        if self.negotiation.get().dmabuf {
            // The consumer took the GPU buffers: the caller copies the frame into the one this buffer holds, on the GPU.
            let held = self.gpu.as_ref().and_then(|gpu| {
                let fd = data.fd();
                gpu.cast
                    .buffers
                    .iter()
                    .position(|cast| std::os::fd::AsRawFd::as_raw_fd(&cast.fd) == fd)
                    .map(|index| (index, gpu.cast.buffers[index].offset, gpu.cast.buffers[index].stride))
            });
            let Some((index, offset, stride)) = held else {
                table.cancel(claim);
                return false;
            };
            let outcome = {
                let mut plane_source = GpuPlane {
                    source,
                    session: self.session,
                    buffer: index,
                };
                table.capture(claim, tick, capture, &mut plane_source)
            };
            let chunk = data.chunk_mut();
            return match outcome {
                CaptureOutcome::Copied(_) => {
                    *chunk.size_mut() = stride.saturating_mul(self.format.size().height);
                    *chunk.stride_mut() = i32::try_from(stride).unwrap_or(i32::MAX);
                    *chunk.offset_mut() = offset;
                    true
                }
                CaptureOutcome::Refused(_) => {
                    *chunk.size_mut() = 0;
                    false
                }
            };
        }
        let Some(length) = self.format.bytes() else {
            table.cancel(claim);
            return false;
        };
        let Some(bytes) = data.data() else {
            table.cancel(claim);
            return false;
        };
        let Some(plane) = bytes.get_mut(..length) else {
            table.cancel(claim);
            return false;
        };
        let outcome = {
            let mut plane_source = Plane { source, plane };
            table.capture(claim, tick, capture, &mut plane_source)
        };
        let chunk = data.chunk_mut();
        match outcome {
            CaptureOutcome::Copied(_) => {
                *chunk.size_mut() = length as u32;
                *chunk.stride_mut() = self.format.stride() as i32;
                *chunk.offset_mut() = 0;
                true
            }
            CaptureOutcome::Refused(_) => {
                *chunk.size_mut() = 0;
                false
            }
        }
        // Dropping the buffer queues it to the stream.
    }
}

/// The PipeWire streams of the granted capture sessions.
///
/// It has no connection until the first stream starts, and it holds none once the last stream
/// has ended. Field order matters: the streams drop before the connection they belong to.
pub struct PipewireExport {
    /// The streams, by the session each serves.
    exports: BTreeMap<SessionId, PipewireExportStream>,
    /// The connection the streams share, if any stream is live.
    connection: Option<PipewireConnection>,
    /// The daemon socket to connect to. [`None`] uses the environment's default.
    socket: Option<PathBuf>,
    /// How many connections the export has opened, so each has its own number.
    connections: u64,
}

impl Default for PipewireExport {
    fn default() -> Self {
        Self::new()
    }
}

impl PipewireExport {
    /// An export that connects to the daemon the environment names.
    pub fn new() -> Self {
        Self {
            exports: BTreeMap::new(),
            connection: None,
            socket: None,
            connections: 0,
        }
    }

    /// An export that connects to the daemon listening on `socket`, instead of the one the
    /// environment names. A session names its daemon this way when it must not reach the
    /// user's own, and a test names its private one.
    pub fn with_socket(socket: PathBuf) -> Self {
        Self {
            exports: BTreeMap::new(),
            connection: None,
            socket: Some(socket),
            connections: 0,
        }
    }

    /// Starts the stream for `session` and answers its node id. The stream advertises `refresh_mhz` (the refresh of
    /// the output its target is on, in millihertz; zero takes [`DEFAULT_REFRESH_MHZ`]) and sends at most that many
    /// frames a second, in shared memory.
    ///
    /// The session must hold [`CaptureStream::Granted`] and must not have stopped. Any other
    /// session is refused before PipeWire is touched, so no stream and no node id come into
    /// being for it. Starting an already-exported session answers its existing node.
    pub fn start(
        &mut self,
        table: &Table,
        session: SessionId,
        caller: ClientId,
        refresh_mhz: u32,
    ) -> Result<u32, ExportError> {
        self.start_offering(table, session, caller, refresh_mhz, None)
    }

    /// [`PipewireExport::start`], with the GPU buffers the stream offers besides shared memory when `gpu` names them
    /// for an output's session. A View or window session offers shared memory alone and drops them.
    pub fn start_offering(
        &mut self,
        table: &Table,
        session: SessionId,
        caller: ClientId,
        refresh_mhz: u32,
        gpu: Option<CastBuffers>,
    ) -> Result<u32, ExportError> {
        let entry = table.get(session).ok_or(ExportError::Unknown)?;
        if entry.owner() != caller {
            return Err(ExportError::NotOwner);
        }
        if entry.stream() != CaptureStream::Granted {
            return Err(ExportError::NotGranted);
        }
        if entry.stopped().is_some() {
            return Err(ExportError::Stopped);
        }
        if let Some(export) = self.exports.get(&session) {
            return Ok(export.node);
        }
        let format = entry.format();
        let refresh_mhz = if refresh_mhz == 0 {
            DEFAULT_REFRESH_MHZ
        } else {
            refresh_mhz
        };

        if self.connection.is_none() {
            self.connections += 1;
            self.connection = Some(PipewireConnection::open(self.socket.as_deref(), self.connections)?);
        }
        let connection = self
            .connection
            .as_ref()
            .ok_or_else(|| ExportError::Pipewire("no connection".to_owned()))?;
        let core = connection.core.clone();
        let mainloop = connection.mainloop.clone();

        let name = format!("gnoblin-capture-{}", session.get());
        let stream = StreamRc::new(
            core,
            &name,
            properties! {
                *pipewire::keys::NODE_NAME => name.as_str(),
                *pipewire::keys::MEDIA_TYPE => "Video",
                *pipewire::keys::MEDIA_CATEGORY => "Capture",
                *pipewire::keys::MEDIA_CLASS => "Video/Source",
                *pipewire::keys::NODE_ALWAYS_PROCESS => "true",
                "node.want-driver" => "true",
            },
        )
        .map_err(pipewire_error)?;
        let gpu = gpu
            .filter(|cast| matches!(entry.target(), Target::Output(_)) && !cast.buffers.is_empty())
            .map(|cast| {
                Rc::new(GpuBuffers {
                    taken: RefCell::new(vec![false; cast.buffers.len()]),
                    memfds: RefCell::new(Vec::new()),
                    cast,
                })
            });
        let shm_format = format_pod(format, refresh_mhz, None)?;
        let buffer_pod = buffer_pod(format)?;
        // A stream with GPU buffers offers the format with their modifier first; the consumer's formats choose. It
        // answers the buffers once it knows which (`param_changed`), so none go with the offer.
        let gpu_answer = match &gpu {
            Some(gpu) => {
                let stride = gpu.cast.buffers.first().map_or(0, |buffer| buffer.stride);
                Some((
                    format_pod(format, refresh_mhz, Some(gpu.cast.modifier))?,
                    buffers_pod(
                        gpu.cast.buffers.len(),
                        stride.saturating_mul(format.size().height),
                        stride,
                        1 << spa::sys::SPA_DATA_DmaBuf,
                    )?,
                ))
            }
            None => None,
        };
        let offered: Vec<&[u8]> = match &gpu_answer {
            Some((gpu_format, _)) => vec![gpu_format, &shm_format],
            None => vec![&shm_format, &buffer_pod],
        };
        let mut params = offered
            .into_iter()
            .map(|bytes| Pod::from_bytes(bytes).ok_or_else(|| ExportError::Pipewire("format pod".to_owned())))
            .collect::<Result<Vec<&Pod>, ExportError>>()?;
        // The daemon fixes the format, then waits for the buffers this stream answers with; without
        // them the link never leaves Paused. What it fixed is kept, so a picture goes only into a buffer of the size
        // the stream offered last, and of the kind (GPU or shared memory) the consumer took.
        let buffers = Rc::new(RefCell::new(buffer_pod.clone()));
        let answer = Rc::clone(&buffers);
        let gpu_buffers = gpu_answer.as_ref().map(|(_, buffers)| buffers.clone());
        let negotiation = Rc::new(Cell::new(FixedFormat::default()));
        let heard = Rc::clone(&negotiation);
        let mut builder = stream
            .add_local_listener_with_user_data(())
            .param_changed(move |output, _, id, param| {
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let info = param.and_then(|param| {
                    let mut info = VideoInfoRaw::new();
                    info.parse(param).ok()?;
                    Some(info)
                });
                let dmabuf = param.is_some_and(names_modifier);
                heard.set(FixedFormat {
                    size: info.map(|info| Size::new(info.size().width, info.size().height)),
                    dmabuf,
                    count: heard.get().count.wrapping_add(1),
                });
                if param.is_none() {
                    return;
                }
                let shm = answer.borrow();
                let bytes = match &gpu_buffers {
                    Some(gpu) if dmabuf => gpu.as_slice(),
                    _ => shm.as_slice(),
                };
                if let Some(buffers) = Pod::from_bytes(bytes) {
                    let _ = output.update_params(&mut [buffers]);
                }
            });
        let mut flags = StreamFlags::AUTOCONNECT | StreamFlags::DRIVER;
        if let Some(gpu) = &gpu {
            // The stream allocates its buffers: the caller's dmabufs, or memfds it maps itself for shared memory.
            flags |= StreamFlags::ALLOC_BUFFERS;
            let adding = Rc::clone(gpu);
            let removing = Rc::clone(gpu);
            let fixed = Rc::clone(&negotiation);
            let shm_size = u32::try_from(format.bytes().unwrap_or(0)).unwrap_or(0);
            let dmabuf_size = gpu
                .cast
                .buffers
                .first()
                .map_or(0, |buffer| buffer.stride.saturating_mul(format.size().height));
            builder = builder
                .add_buffer(move |_, _, buffer| {
                    if fixed.get().dmabuf {
                        let mut taken = adding.taken.borrow_mut();
                        let free = taken.iter().position(|taken| !taken);
                        if let Some(index) = free
                            && let Some(cast) = adding.cast.buffers.get(index)
                            && buffers::attach_dmabuf(buffer, cast.fd.as_fd(), dmabuf_size, index)
                        {
                            taken[index] = true;
                        }
                    } else if let Some(memfd) = buffers::attach_memfd(buffer, shm_size) {
                        adding.memfds.borrow_mut().push(memfd);
                    }
                })
                .remove_buffer(move |_, _, buffer| {
                    if let Some(index) = buffers::dmabuf_index(buffer) {
                        if let Some(taken) = removing.taken.borrow_mut().get_mut(index) {
                            *taken = false;
                        }
                    } else if let Some(fd) = buffers::plane_fd(buffer) {
                        removing.memfds.borrow_mut().retain(|memfd| memfd.raw_fd() != fd);
                    }
                });
        } else {
            flags |= StreamFlags::MAP_BUFFERS;
        }
        let listener = builder.register().map_err(pipewire_error)?;
        stream
            .connect(Direction::Output, None, flags, &mut params)
            .map_err(pipewire_error)?;
        let node = wait_for_node(&mainloop, &stream)?;

        self.exports.insert(
            session,
            PipewireExportStream {
                session,
                format,
                node,
                buffers,
                _listener: listener,
                stream,
                refresh_mhz,
                interval: Duration::from_nanos(1_000_000_000_000 / u64::from(refresh_mhz)),
                next_frame: Instant::now(),
                sent: None,
                negotiation,
                negotiations_seen: 0,
                first_frame: true,
                gpu,
            },
        );
        Ok(node)
    }

    /// The node id of `session`, if `caller` opened it and it has a stream.
    pub fn node_id(&self, table: &Table, session: SessionId, caller: ClientId) -> Result<u32, ExportError> {
        let entry = table.get(session).ok_or(ExportError::Unknown)?;
        if entry.owner() != caller {
            return Err(ExportError::NotOwner);
        }
        self.exports
            .get(&session)
            .map(|export| export.node)
            .ok_or(ExportError::NotExported)
    }

    /// Whether any stream is live, so the compositor only pumps when one is.
    pub fn is_live(&self) -> bool {
        !self.exports.is_empty()
    }

    /// Whether `session` has a stream.
    pub fn serves(&self, session: SessionId) -> bool {
        self.exports.contains_key(&session)
    }

    /// The descriptor of the connection's loop, while a stream is live, with the connection's number (a connection
    /// opened after the last one closed has a new one). It turns readable when the daemon has sent the streams
    /// something: a format to take, a buffer back, a consumer that paused or resumed. A caller that watches it calls
    /// [`PipewireExport::dispatch`] when it does and pumps after, so a picture that waited on the daemon goes as soon as
    /// the daemon answers and not on whatever pump comes next.
    pub fn events_fd(&self) -> Option<(u64, BorrowedFd<'_>)> {
        self.connection
            .as_ref()
            .map(|connection| (connection.number, connection.mainloop.loop_().fd()))
    }

    /// Handles what the daemon has sent, without producing a frame: the call for [`PipewireExport::events_fd`]
    /// turning readable.
    pub fn dispatch(&self) {
        if let Some(connection) = &self.connection {
            connection.mainloop.loop_().iterate(Timeout::Finite(Duration::ZERO));
        }
    }

    /// The targets of the streaming sessions whose interval is up and whose format is fixed, so a pump now would send
    /// a picture of each if the source holds one the stream has not sent. A caller that reads pictures back only when
    /// a stream asks reads these before the pump.
    pub fn due_targets(&self, table: &Table) -> Vec<Target> {
        let now = Instant::now();
        self.exports
            .values()
            .filter(|export| {
                now >= export.next_frame
                    && export.stream.state() == StreamState::Streaming
                    && export.format_fixed()
                    && !export.negotiation.get().dmabuf
            })
            .filter_map(|export| export.target(table))
            .collect()
    }

    /// The earliest moment a streaming session whose format is fixed has its interval up while the source holds a
    /// picture it has not sent: when the caller should pump again even if nothing else happens before then. [`None`]
    /// when no stream is waiting, which includes a stream whose source cannot say which picture it holds. A stream
    /// that waits on the daemon (paused, or renegotiating) is not polled: the daemon's answer arrives on
    /// [`PipewireExport::events_fd`].
    pub fn next_due(&self, table: &Table, source: &dyn PlaneSource) -> Option<Instant> {
        self.exports
            .values()
            .filter(|export| export.stream.state() == StreamState::Streaming && export.format_fixed())
            .filter(|export| {
                export
                    .target(table)
                    .and_then(|target| source.drawn_at(target))
                    .is_some_and(|drawn| Some(drawn) != export.last_sent())
            })
            .map(|export| export.next_frame)
            .min()
    }

    /// Advances every live stream by one iteration of the connection, ends the streams whose
    /// authority has gone, and produces a frame for each streaming session the table allows whose interval is up and
    /// whose source holds a new picture. Answers how many frames were sent.
    pub fn pump(&mut self, table: &mut Table, tick: Tick, capture: Capture, source: &mut dyn PlaneSource) -> usize {
        self.reap(table);
        self.dispatch();
        let mut sent = 0;
        for export in self.exports.values_mut() {
            if export.frame(table, tick, capture, source) {
                sent += 1;
            }
        }
        sent
    }

    /// Drops every stream whose session is gone, stopped, or no longer granted, and the connection when no stream
    /// is left. An ended stream is disconnected and the daemon synced before it is dropped, so its node is gone
    /// before the compositor could send another frame for it.
    pub fn reap(&mut self, table: &Table) {
        let ended: Vec<SessionId> = self
            .exports
            .keys()
            .copied()
            .filter(|session| {
                !table
                    .get(*session)
                    .is_some_and(|entry| entry.stream() == CaptureStream::Granted && entry.stopped().is_none())
            })
            .collect();
        if ended.is_empty() {
            return;
        }
        let removed: Vec<PipewireExportStream> = ended
            .iter()
            .filter_map(|session| self.exports.remove(session))
            .collect();
        if let Some(connection) = &self.connection {
            for export in &removed {
                let _ = export.stream.disconnect();
            }
            sync_ended(connection);
        }
        drop(removed);
        if self.exports.is_empty() {
            self.connection = None;
        }
    }
}

/// How long a reaped stream's disconnect may take to reach the daemon before the compositor treats the stream as
/// ended anyway.
const END_TIMEOUT: Duration = Duration::from_secs(2);

/// Runs a core roundtrip, so the daemon has handled every request sent before it, the disconnects included, or
/// until [`END_TIMEOUT`] passes.
fn sync_ended(connection: &PipewireConnection) {
    let Ok(pending) = connection.core.sync(0) else {
        return;
    };
    let answered = Rc::new(RefCell::new(false));
    let done = Rc::clone(&answered);
    let _listener = connection
        .core
        .add_listener_local()
        .done(move |_, seq| {
            if seq.raw() == pending.raw() {
                *done.borrow_mut() = true;
            }
        })
        .register();
    let started = Instant::now();
    while !*answered.borrow() && started.elapsed() < END_TIMEOUT {
        connection
            .mainloop
            .loop_()
            .iterate(Timeout::Finite(Duration::from_millis(10)));
    }
}

/// Iterates the loop until the daemon has given `stream` a node and the stream is paused or
/// streaming, or until the deadline passes.
fn wait_for_node(mainloop: &MainLoopRc, stream: &StreamRc) -> Result<u32, ExportError> {
    let started = Instant::now();
    loop {
        let state = stream.state();
        if let StreamState::Error(message) = &state {
            return Err(ExportError::Pipewire(message.clone()));
        }
        let node = stream.node_id();
        if node != u32::MAX && matches!(state, StreamState::Paused | StreamState::Streaming) {
            return Ok(node);
        }
        if started.elapsed() >= START_DEADLINE {
            return Err(ExportError::Pipewire(
                "the stream never appeared in the daemon".to_owned(),
            ));
        }
        mainloop.loop_().iterate(Timeout::Finite(Duration::from_millis(10)));
    }
}

/// Whether the format `param` fixes names a DRM format modifier: the consumer took the format the GPU buffers go with.
pub(crate) fn names_modifier(param: &Pod) -> bool {
    PodDeserializer::deserialize_any_from(param.as_bytes()).is_ok_and(|(_, value)| {
        matches!(value, Value::Object(object)
            if object.properties.iter().any(|property| property.key == FormatProperties::VideoModifier.as_raw()))
    })
}

/// The video format a stream offers: the session's pixel layout, size and the advertised rate, `refresh_mhz`
/// millihertz, and with `modifier` the DRM format modifier of the GPU buffers it hands a consumer that takes it.
fn format_pod(format: Format, refresh_mhz: u32, modifier: Option<u64>) -> Result<Vec<u8>, ExportError> {
    let video = match format.pixel() {
        PixelFormat::Argb8888 => VideoFormat::BGRA,
        PixelFormat::Xrgb8888 => VideoFormat::BGRx,
    };
    let size = format.size();
    let mut object = spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(FormatProperties::VideoFormat, Id, video),
        spa::pod::property!(
            FormatProperties::VideoSize,
            Rectangle,
            Rectangle {
                width: size.width,
                height: size.height
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoFramerate,
            Fraction,
            Fraction {
                num: refresh_mhz,
                denom: 1000
            }
        ),
    );
    if let Some(modifier) = modifier {
        // Mandatory: a consumer that does not name the modifier does not take this format, and takes the next one.
        object.properties.push(Property {
            key: FormatProperties::VideoModifier.as_raw(),
            flags: PropertyFlags::MANDATORY,
            value: Value::Long(i64::from_ne_bytes(modifier.to_ne_bytes())),
        });
    }
    serialise(&Value::Object(object), "format")
}

/// The buffer layout a stream needs in shared memory: [`BUFFER_COUNT`] memfd planes, each holding one frame.
fn buffer_pod(format: Format) -> Result<Vec<u8>, ExportError> {
    let bytes = format
        .bytes()
        .ok_or_else(|| ExportError::Pipewire("the format has no size".to_owned()))?;
    let bytes = u32::try_from(bytes).map_err(pipewire_error)?;
    let stride = format.stride();
    // One bit per memory type: memfd, the only shared memory this producer maps.
    buffers_pod(BUFFER_COUNT, bytes, stride, 1 << spa::sys::SPA_DATA_MemFd)
}

/// A buffer layout: `count` buffers of one plane of `size` bytes, rows `stride` apart, of the memory types
/// `data_types` names (one bit per `spa_data_type`).
fn buffers_pod(count: usize, size: u32, stride: u32, data_types: u32) -> Result<Vec<u8>, ExportError> {
    let int = |key: u32, value: i32| Property {
        key,
        flags: PropertyFlags::empty(),
        value: Value::Int(value),
    };
    let number = |value: u32| i32::try_from(value).map_err(pipewire_error);
    let object = Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![
            int(
                spa::sys::SPA_PARAM_BUFFERS_buffers,
                i32::try_from(count).map_err(pipewire_error)?,
            ),
            int(spa::sys::SPA_PARAM_BUFFERS_blocks, 1),
            int(spa::sys::SPA_PARAM_BUFFERS_size, number(size)?),
            int(spa::sys::SPA_PARAM_BUFFERS_stride, number(stride)?),
            int(spa::sys::SPA_PARAM_BUFFERS_align, 16),
            int(spa::sys::SPA_PARAM_BUFFERS_dataType, number(data_types)?),
        ],
    };
    serialise(&Value::Object(object), "buffers")
}

fn serialise(value: &Value, what: &str) -> Result<Vec<u8>, ExportError> {
    PodSerializer::serialize(Cursor::new(Vec::new()), value)
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|error| ExportError::Pipewire(format!("serialise the {what} params: {error}")))
}

#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[cfg(test)]
mod tests;
