//! Frame-accurate observation of a session, and a client that draws in character cells as a terminal does.
//!
//! [`FrameRecorder`] copies every frame the compositor draws with `wlr-screencopy` (`copy_with_damage`, asked again as soon
//! as the last copy is ready) and keeps what a caller measures of each, so a test sees what a person sees frame by frame,
//! not the tree's batches, which can hold a state no frame drew or miss one a frame did. [`CellClient`] answers each
//! configure at once, on a thread of its own, the way a terminal does: the largest size in whole cells that fits, or
//! exactly the size when the configure says the window is maximised, fullscreen or tiled on an edge. It paints its
//! window one colour, so a frame shows where its edges are.

use std::fs::File;
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1};

/// How long one wait for the compositor lasts before the stop flag is read again.
const POLL: Duration = Duration::from_millis(50);

/// One frame the compositor drew, as `wlr-screencopy` copied it.
pub struct Shot<'a> {
    width: u32,
    height: u32,
    stride: u32,
    data: &'a [u8],
}

/// Whether two colours (without alpha) differ by at most 6 on each channel.
fn near(a: u32, b: u32) -> bool {
    (0..3).all(|channel| ((a >> (8 * channel)) & 0xff).abs_diff((b >> (8 * channel)) & 0xff) <= 6)
}

impl Shot<'_> {
    /// The frame's width and height in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The colour at (`x`, `y`) without its alpha, or `None` off the output.
    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        let (column, row) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
        if column >= self.width || row >= self.height {
            return None;
        }
        let at = row as usize * self.stride as usize + column as usize * 4;
        let bytes: [u8; 4] = self.data.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes) & 0x00ff_ffff)
    }

    /// The first column right of `from` on its row whose colour is not the colour at `from`: the right edge of what is
    /// drawn there.
    pub fn edge_right(&self, from: (i32, i32)) -> Option<i32> {
        let colour = self.pixel(from.0, from.1)?;
        (from.0..i32::try_from(self.width).ok()?).find(|x| self.pixel(*x, from.1) != Some(colour))
    }

    /// The columns, as the first one and one past the last, that hold a pixel within 6 per channel of one of `colours` in any row
    /// (a renderer that blends in another colour space differs by a little); `None` when none does.
    pub fn columns_of(&self, colours: &[u32]) -> Option<(i32, i32)> {
        let (mut first, mut last): (Option<u32>, u32) = (None, 0);
        for row in 0..self.height {
            for column in 0..self.width {
                let at = row as usize * self.stride as usize + column as usize * 4;
                let Some(bytes) = self
                    .data
                    .get(at..at + 4)
                    .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                else {
                    continue;
                };
                let pixel = u32::from_le_bytes(bytes) & 0x00ff_ffff;
                if colours.iter().any(|colour| near(pixel, *colour)) {
                    first = Some(first.map_or(column, |first| first.min(column)));
                    last = last.max(column + 1);
                }
            }
        }
        Some((i32::try_from(first?).ok()?, i32::try_from(last).ok()?))
    }

    /// The rows, as the first one and one past the last, that hold a pixel within 6 per channel of one of `colours` in any column;
    /// `None` when none does.
    pub fn rows_of(&self, colours: &[u32]) -> Option<(i32, i32)> {
        let (mut first, mut last): (Option<u32>, u32) = (None, 0);
        for row in 0..self.height {
            for column in 0..self.width {
                let at = row as usize * self.stride as usize + column as usize * 4;
                let Some(bytes) = self
                    .data
                    .get(at..at + 4)
                    .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                else {
                    continue;
                };
                let pixel = u32::from_le_bytes(bytes) & 0x00ff_ffff;
                if colours.iter().any(|colour| near(pixel, *colour)) {
                    first = Some(first.map_or(row, |first| first.min(row)));
                    last = last.max(row + 1);
                    break;
                }
            }
        }
        Some((i32::try_from(first?).ok()?, i32::try_from(last).ok()?))
    }

    /// The first row below `from` in its column whose colour is not the colour at `from`: the bottom edge of what is drawn
    /// there.
    pub fn edge_down(&self, from: (i32, i32)) -> Option<i32> {
        let colour = self.pixel(from.0, from.1)?;
        (from.1..i32::try_from(self.height).ok()?).find(|y| self.pixel(from.0, *y) != Some(colour))
    }
}

/// The shared-memory buffer a copy needs, as the compositor advertised it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

/// Where one copy of a frame is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Copying {
    /// Asked for, until the compositor names a shared-memory buffer for it.
    #[default]
    Asked,
    /// The first shared-memory buffer it named; more may follow until it says it is done.
    Sized(Layout),
    /// It named every buffer it takes: the first shared-memory one is used.
    Known(Layout),
    Ready,
    Failed,
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for Copying {
    fn event(
        state: &mut Self,
        _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        *state = match (event, *state) {
            (
                zwlr_screencopy_frame_v1::Event::Buffer {
                    format,
                    width,
                    height,
                    stride,
                },
                Copying::Asked,
            ) => format.into_result().map_or(Copying::Asked, |format| {
                Copying::Sized(Layout {
                    format,
                    width,
                    height,
                    stride,
                })
            }),
            (zwlr_screencopy_frame_v1::Event::BufferDone, Copying::Sized(layout)) => Copying::Known(layout),
            (zwlr_screencopy_frame_v1::Event::BufferDone, _) | (zwlr_screencopy_frame_v1::Event::Failed, _) => {
                Copying::Failed
            }
            (zwlr_screencopy_frame_v1::Event::Ready { .. }, Copying::Known(..)) => Copying::Ready,
            (_, held) => held,
        };
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Copying {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Copying: ignore wl_output::WlOutput);
delegate_noop!(Copying: ignore wl_shm::WlShm);
delegate_noop!(Copying: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Copying: ignore wl_buffer::WlBuffer);
delegate_noop!(Copying: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1);

/// Dispatches `queue` until `done` holds for `state`, reading the socket at most [`POLL`] at a time. False when `stop` was
/// set first, or the connection failed.
fn wait_for<S>(
    connection: &Connection,
    queue: &mut EventQueue<S>,
    state: &mut S,
    stop: &AtomicBool,
    done: impl Fn(&S) -> bool,
) -> bool {
    loop {
        if queue.dispatch_pending(state).is_err() {
            return false;
        }
        if done(state) {
            return true;
        }
        if stop.load(Ordering::SeqCst) || connection.flush().is_err() {
            return false;
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: i64::try_from(POLL.as_nanos()).unwrap_or(50_000_000),
        };
        let readable = {
            let mut fds = [PollFd::from_borrowed_fd(guard.connection_fd(), PollFlags::IN)];
            poll(&mut fds, Some(&timeout)).is_ok_and(|count| count > 0)
        };
        if readable && guard.read().is_err() {
            return false;
        }
    }
}

/// Copies every frame the session draws, from when it starts until it is finished, and keeps what `measure` makes of each.
pub struct FrameRecorder<T> {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Vec<T>>>,
}

impl<T: Send + 'static> FrameRecorder<T> {
    /// Starts copying the frames of the session listening on `socket`, and returns once the first frame is copied.
    pub fn start(socket: &Path, measure: impl FnMut(&Shot<'_>) -> T + Send + 'static) -> Self {
        Self::copying(socket, false, measure)
    }

    /// [`FrameRecorder::start`], with the pointer drawn into every copy (`overlay_cursor`), as a person sees it.
    pub fn start_with_cursor(socket: &Path, measure: impl FnMut(&Shot<'_>) -> T + Send + 'static) -> Self {
        Self::copying(socket, true, measure)
    }

    fn copying(socket: &Path, cursor: bool, mut measure: impl FnMut(&Shot<'_>) -> T + Send + 'static) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let (started, first) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("frame-recorder".to_owned())
            .spawn(move || {
                let connection = Connection::from_socket(stream).expect("a client connection");
                let (globals, mut queue) = registry_queue_init::<Copying>(&connection).expect("the global list");
                let qh = queue.handle();
                let output: wl_output::WlOutput =
                    globals.bind(&qh, 1..=4, ()).expect("the session advertises wl_output");
                let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_shm");
                let manager: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 = globals
                    .bind(&qh, 3..=3, ())
                    .expect("the session advertises zwlr_screencopy_manager_v1 3");
                let mut kept = Vec::new();
                let mut pool: Option<(Layout, File, wl_buffer::WlBuffer, Vec<u8>)> = None;
                // Held until the first frame is copied: that copy is the frame shown now, and every later one waits for the
                // next frame drawn.
                let mut started = Some(started);
                loop {
                    let mut state = Copying::Asked;
                    let frame = manager.capture_output(i32::from(cursor), &output, &qh, ());
                    if !wait_for(&connection, &mut queue, &mut state, &stopping, |state| {
                        matches!(state, Copying::Known(..) | Copying::Failed)
                    }) {
                        frame.destroy();
                        break;
                    }
                    let Copying::Known(layout) = state else {
                        frame.destroy();
                        continue;
                    };
                    let Layout {
                        format,
                        width,
                        height,
                        stride,
                    } = layout;
                    if pool.as_ref().is_none_or(|(held, ..)| *held != layout) {
                        let length = stride * height;
                        let file = tempfile::tempfile().expect("a shared memory file");
                        file.set_len(u64::from(length)).expect("a buffer that big");
                        let shm_pool = shm.create_pool(
                            std::os::fd::AsFd::as_fd(&file),
                            i32::try_from(length).expect("a length"),
                            &qh,
                            (),
                        );
                        let buffer = shm_pool.create_buffer(
                            0,
                            i32::try_from(width).expect("a width"),
                            i32::try_from(height).expect("a height"),
                            i32::try_from(stride).expect("a stride"),
                            format,
                            &qh,
                            (),
                        );
                        shm_pool.destroy();
                        pool = Some((layout, file, buffer, vec![0; length as usize]));
                    }
                    let (_, file, buffer, data) = pool.as_mut().expect("the pool");
                    if started.is_some() {
                        frame.copy(buffer);
                    } else {
                        frame.copy_with_damage(buffer);
                    }
                    if !wait_for(&connection, &mut queue, &mut state, &stopping, |state| {
                        matches!(state, Copying::Ready | Copying::Failed)
                    }) {
                        frame.destroy();
                        break;
                    }
                    frame.destroy();
                    if state == Copying::Ready && file.read_exact_at(data, 0).is_ok() {
                        kept.push(measure(&Shot {
                            width,
                            height,
                            stride,
                            data,
                        }));
                        if let Some(started) = started.take() {
                            let _ = started.send(());
                        }
                    }
                }
                kept
            })
            .expect("the recorder thread");
        first
            .recv_timeout(Duration::from_secs(30))
            .expect("the recorder copied the first frame");
        Self {
            stop,
            thread: Some(thread),
        }
    }

    /// Stops copying and returns what was measured of each frame, in the order they were drawn.
    pub fn finish(mut self) -> Vec<T> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().and_then(super::join_worker).unwrap_or_default()
    }
}

impl<T> Drop for FrameRecorder<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// What the cell client knows.
struct Cells {
    cell: (i32, i32),
    colour: u32,
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    /// The size and states of the last toplevel configure, which its `xdg_surface.configure` makes current.
    pending: (i32, i32, Vec<u32>),
    /// The size it draws when a configure names none.
    own: (i32, i32),
    /// The size it drew last, shared with the test.
    drawn: Arc<Mutex<(i32, i32)>>,
    /// Every size it committed, in order, shared with the test.
    history: Arc<Mutex<Vec<(i32, i32)>>>,
    /// How long it waits, after the first picture, between acknowledging a configure and drawing it: a client busy with other work.
    lag: Duration,
}

impl Cells {
    /// Draws `size` in the colour, with the window geometry set to it, and commits.
    fn draw(&mut self, qh: &QueueHandle<Self>, size: (i32, i32)) {
        let (width, height) = size;
        let stride = width * 4;
        let length = usize::try_from(stride * height).expect("a length");
        let file = tempfile::tempfile().expect("a shared memory file");
        let bytes: Vec<u8> = self.colour.to_le_bytes().iter().copied().cycle().take(length).collect();
        file.write_all_at(&bytes, 0).expect("the pixels");
        let pool = self.shm.create_pool(
            std::os::fd::AsFd::as_fd(&file),
            i32::try_from(length).expect("a length"),
            qh,
            (),
        );
        let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, qh, ());
        pool.destroy();
        self.xdg.set_window_geometry(0, 0, width, height);
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage(0, 0, width, height);
        self.surface.commit();
        self.own = size;
        *self.drawn.lock().expect("the drawn size") = size;
        self.history.lock().expect("the sizes drawn").push(size);
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Cells {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, states } = event {
            let states = states
                .as_chunks::<4>()
                .0
                .iter()
                .map(|state| u32::from_ne_bytes(*state))
                .collect();
            state.pending = (width, height, states);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Cells {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            let (width, height, ref states) = state.pending;
            let size = if width <= 0 || height <= 0 {
                state.own
            } else if states.iter().any(|state| matches!(state, 1 | 2 | 5..=8)) {
                // Maximised, fullscreen or tiled on an edge: the size exactly, the last cell padded.
                (width, height)
            } else {
                (
                    (width / state.cell.0).max(1) * state.cell.0,
                    (height / state.cell.1).max(1) * state.cell.1,
                )
            };
            // The first picture is not held up: only a window that is up has to catch up with a new size.
            if !state.lag.is_zero() && !state.history.lock().expect("the sizes drawn").is_empty() {
                std::thread::sleep(state.lag);
            }
            state.draw(qh, size);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Cells {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Cells {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Cells: ignore wl_surface::WlSurface);
delegate_noop!(Cells: ignore wl_buffer::WlBuffer);
delegate_noop!(Cells: ignore wl_shm::WlShm);
delegate_noop!(Cells: wl_shm_pool::WlShmPool);
delegate_noop!(Cells: wl_compositor::WlCompositor);
delegate_noop!(Cells: zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(Cells: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);

/// A window that draws whole character cells of `cell` in one colour and answers each configure at once, on a thread of
/// its own, as a terminal does. It asks for the desktop's titlebar. The thread ends when the session closes the connection.
pub struct CellClient {
    drawn: Arc<Mutex<(i32, i32)>>,
    history: Arc<Mutex<Vec<(i32, i32)>>>,
    _thread: JoinHandle<()>,
}

impl CellClient {
    /// Maps a window of `app_id` at `size` (whole cells) on the session listening on `socket`.
    pub fn map(socket: &Path, app_id: &str, cell: (i32, i32), size: (i32, i32), colour: u32) -> Self {
        Self::map_lagging(socket, app_id, cell, size, colour, Duration::ZERO)
    }

    /// [`map`](Self::map) for a client that draws each size `lag` after it acknowledged the configure that asked for it, once its
    /// first picture is up, as a client does on a busy machine: until then the compositor has only the picture of the old size.
    pub fn map_lagging(
        socket: &Path,
        app_id: &str,
        cell: (i32, i32),
        size: (i32, i32),
        colour: u32,
        lag: Duration,
    ) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let drawn = Arc::new(Mutex::new((0, 0)));
        let shared = Arc::clone(&drawn);
        let history = Arc::new(Mutex::new(Vec::new()));
        let committed = Arc::clone(&history);
        let app_id = app_id.to_owned();
        let thread = std::thread::Builder::new()
            .name("cell-client".to_owned())
            .spawn(move || {
                let connection = Connection::from_socket(stream).expect("a client connection");
                let (globals, mut queue) = registry_queue_init::<Cells>(&connection).expect("the global list");
                let qh = queue.handle();
                let compositor: wl_compositor::WlCompositor = globals
                    .bind(&qh, 1..=4, ())
                    .expect("the session advertises wl_compositor");
                let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_shm");
                let base: xdg_wm_base::XdgWmBase = globals
                    .bind(&qh, 1..=6, ())
                    .expect("the session advertises xdg_wm_base");
                let decorations: zxdg_decoration_manager_v1::ZxdgDecorationManagerV1 = globals
                    .bind(&qh, 1..=1, ())
                    .expect("the session advertises zxdg_decoration_manager_v1");
                let surface = compositor.create_surface(&qh, ());
                let xdg = base.get_xdg_surface(&surface, &qh, ());
                let toplevel = xdg.get_toplevel(&qh, ());
                toplevel.set_app_id(app_id.clone());
                toplevel.set_title(app_id);
                let decoration = decorations.get_toplevel_decoration(&toplevel, &qh, ());
                decoration.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
                surface.commit();
                let mut state = Cells {
                    cell,
                    colour,
                    shm,
                    surface,
                    xdg,
                    pending: (0, 0, Vec::new()),
                    own: size,
                    drawn: shared,
                    history: committed,
                    lag,
                };
                while queue.blocking_dispatch(&mut state).is_ok() {}
                drop((toplevel, decoration, base, compositor));
            })
            .expect("the cell client's thread");
        Self {
            drawn,
            history,
            _thread: thread,
        }
    }

    /// The size the client drew last.
    pub fn drawn(&self) -> (i32, i32) {
        *self.drawn.lock().expect("the drawn size")
    }

    /// Every size the client has committed, in order: what the compositor drew of it, whatever frames were copied.
    pub fn drawn_sizes(&self) -> Vec<(i32, i32)> {
        self.history.lock().expect("the sizes drawn").clone()
    }
}
