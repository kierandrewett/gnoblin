//! The PipeWire consumer of one output's screen cast.
//!
//! `cast.start` names the node the session publishes an output's frames on. A [`CastReceiver`] connects a video
//! capture stream of its own to that node on a thread of its own, links the two itself (so it works the same on a
//! desktop with a session manager and on a bare daemon, and no session manager moves it elsewhere), and keeps the newest
//! frame for the window to take. The frames are the session's `BGRx` or `BGRA` pixels, which are a Wayland
//! `xrgb8888`/`argb8888` buffer's bytes as they are.

use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use pipewire::context::ContextRc;
use pipewire::link::Link;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;
use pipewire::spa;
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{Pod, Value};
use pipewire::spa::utils::{Direction, Fraction, Rectangle, SpaTypes};
use pipewire::stream::{StreamFlags, StreamRc, StreamState};
use pipewire::types::ObjectType;

/// How long the consumer may take to appear in the daemon and be linked before the receiver gives up.
const LINK_DEADLINE: Duration = Duration::from_secs(10);

/// How long one turn of the receiver's loop waits for the daemon.
const TURN: Duration = Duration::from_millis(10);

/// The pixel layout of a frame, as the session sent it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastPixels {
    /// `BGRx`: blue, green, red and an unused byte, which is Wayland's `xrgb8888` on a little-endian machine.
    Bgrx,
    /// `BGRA`: with alpha, Wayland's `argb8888`.
    Bgra,
}

/// One frame of an output's cast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastFrame {
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
    /// The bytes from one row to the next.
    pub stride: u32,
    /// The pixel layout.
    pub pixels: CastPixels,
    /// The rows, `stride * height` bytes.
    pub data: Vec<u8>,
}

/// What the receiver's thread shares with its owner.
#[derive(Debug, Default)]
struct ReceiverShared {
    /// The newest frame not taken yet.
    frame: Option<CastFrame>,
    /// How many frames arrived with pixels.
    frames: u64,
    /// The negotiated size and layout.
    format: Option<(u32, u32, CastPixels)>,
    /// Why the stream stopped, once it has.
    failure: Option<String>,
}

/// The consumer of one cast, running on a thread of its own until dropped.
pub struct CastReceiver {
    node: u32,
    shared: Arc<Mutex<ReceiverShared>>,
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for CastReceiver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CastReceiver")
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}

impl CastReceiver {
    /// Starts reading the cast on `node` of the daemon at `socket` (the desktop's own daemon when `None`). `wake` is
    /// called, from the receiver's thread, after each frame is kept.
    ///
    /// # Errors
    ///
    /// The error of starting the thread. A daemon that cannot be reached, or a node that cannot be linked, is reported
    /// by [`CastReceiver::failure`].
    pub fn connect(socket: Option<PathBuf>, node: u32, wake: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let shared = Arc::new(Mutex::new(ReceiverShared::default()));
        let quit = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new().name(format!("devkit-cast-{node}")).spawn({
            let shared = Arc::clone(&shared);
            let quit = Arc::clone(&quit);
            move || {
                if let Err(failure) = run(socket, node, &shared, &quit, wake) {
                    lock(&shared).failure = Some(failure);
                }
            }
        })?;
        Ok(Self {
            node,
            shared,
            quit,
            thread: Some(thread),
        })
    }

    /// The node this receiver reads.
    #[must_use]
    pub fn node(&self) -> u32 {
        self.node
    }

    /// The newest frame that arrived since the last take, if one did.
    #[must_use]
    pub fn take_frame(&self) -> Option<CastFrame> {
        lock(&self.shared).frame.take()
    }

    /// How many frames with pixels arrived so far.
    #[must_use]
    pub fn frames(&self) -> u64 {
        lock(&self.shared).frames
    }

    /// The negotiated size and pixel layout, once the stream has one.
    #[must_use]
    pub fn format(&self) -> Option<(u32, u32, CastPixels)> {
        lock(&self.shared).format
    }

    /// Why the stream stopped, once it has.
    #[must_use]
    pub fn failure(&self) -> Option<String> {
        lock(&self.shared).failure.clone()
    }
}

impl Drop for CastReceiver {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(shared: &Arc<Mutex<ReceiverShared>>) -> std::sync::MutexGuard<'_, ReceiverShared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One port the registry announced: its id, its node and whether it sends (an output port) or takes.
#[derive(Clone, Copy, Debug)]
struct RegistryPort {
    id: u32,
    node: u32,
    sends: bool,
}

/// The receiver's thread: connect, consume, link, then turn the loop until told to quit or the stream fails.
fn run(
    socket: Option<PathBuf>,
    node: u32,
    shared: &Arc<Mutex<ReceiverShared>>,
    quit: &Arc<AtomicBool>,
    wake: impl Fn() + Send + 'static,
) -> Result<(), String> {
    static INIT: Once = Once::new();
    INIT.call_once(pipewire::init);
    let mainloop = MainLoopRc::new(None).map_err(|error| format!("the PipeWire loop could not be made: {error}"))?;
    let context = ContextRc::new(&mainloop, None).map_err(|error| format!("the PipeWire context failed: {error}"))?;
    let core = match &socket {
        Some(path) => {
            let stream = UnixStream::connect(path)
                .map_err(|error| format!("the PipeWire daemon at {} cannot be reached: {error}", path.display()))?;
            context.connect_fd_rc(OwnedFd::from(stream), None)
        }
        None => context.connect_rc(None),
    }
    .map_err(|error| format!("the PipeWire daemon cannot be reached: {error}"))?;
    let registry = core
        .get_registry_rc()
        .map_err(|error| format!("the PipeWire registry failed: {error}"))?;
    let ports = Rc::new(RefCell::new(Vec::<RegistryPort>::new()));
    // Declared after the registry so it drops first: a listener outliving its registry writes into freed memory.
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let ports = Rc::clone(&ports);
            move |global| {
                if global.type_ != ObjectType::Port {
                    return;
                }
                let prop = |key: &str| {
                    global
                        .props
                        .and_then(|dict| dict.get(key))
                        .unwrap_or_default()
                        .to_owned()
                };
                ports.borrow_mut().push(RegistryPort {
                    id: global.id,
                    node: prop("node.id").parse().unwrap_or(u32::MAX),
                    sends: prop("port.direction") == "out",
                });
            }
        })
        .global_remove({
            let ports = Rc::clone(&ports);
            move |id| ports.borrow_mut().retain(|port| port.id != id)
        })
        .register();

    let stream = StreamRc::new(
        core.clone(),
        &format!("gnoblin-devkit-{node}"),
        properties! {
            "media.type" => "Video",
            "media.category" => "Capture",
            "media.role" => "Screen"
        },
    )
    .map_err(|error| format!("the consumer stream could not be made: {error}"))?;
    let _stream_listener = stream
        .add_local_listener_with_user_data(Arc::clone(shared))
        .param_changed(|_, shared, id, param| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Some(param) = param else {
                return;
            };
            let mut info = VideoInfoRaw::new();
            if info.parse(param).is_ok() {
                let size = info.size();
                let pixels = if info.format() == VideoFormat::BGRA {
                    CastPixels::Bgra
                } else {
                    CastPixels::Bgrx
                };
                lock(shared).format = Some((size.width, size.height, pixels));
            }
        })
        .process(move |stream, shared| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let chunk = data.chunk();
            let offset = chunk.offset() as usize;
            let size = chunk.size() as usize;
            let stride = u32::try_from(chunk.stride()).unwrap_or(0);
            if size == 0 {
                return;
            }
            let Some(bytes) = data
                .data()
                .and_then(|bytes| bytes.get(offset..offset.saturating_add(size)))
            else {
                return;
            };
            let mut guard = lock(shared);
            let Some((width, height, pixels)) = guard.format else {
                return;
            };
            let stride = if stride == 0 { width.saturating_mul(4) } else { stride };
            let length = (stride as usize).saturating_mul(height as usize);
            let Some(rows) = bytes.get(..length) else {
                return;
            };
            // A frame the window has not taken yet is replaced, and its buffer is reused for the new one.
            let mut data = guard.frame.take().map(|frame| frame.data).unwrap_or_default();
            data.clear();
            data.extend_from_slice(rows);
            guard.frame = Some(CastFrame {
                width,
                height,
                stride,
                pixels,
                data,
            });
            guard.frames = guard.frames.saturating_add(1);
            drop(guard);
            wake();
        })
        .register()
        .map_err(|error| format!("the consumer callbacks could not be registered: {error}"))?;
    let format = consumer_format()?;
    let mut params = [Pod::from_bytes(&format).ok_or("the consumer's format is not a valid pod")?];
    stream
        .connect(Direction::Input, Some(node), StreamFlags::MAP_BUFFERS, &mut params)
        .map_err(|error| format!("the consumer could not connect to node {node}: {error}"))?;

    // The consumer's own node, then both ports, then the link: made here so no session manager is needed.
    let started = Instant::now();
    let mut link: Option<Link> = None;
    while !quit.load(Ordering::Acquire) {
        mainloop.loop_().iterate(Timeout::Finite(TURN));
        match stream.state() {
            StreamState::Error(message) => return Err(format!("the cast stream failed: {message}")),
            StreamState::Unconnected if link.is_some() => {
                return Err("the session ended the cast".to_owned());
            }
            _ => {}
        }
        if link.is_some() {
            continue;
        }
        let consumer = stream.node_id();
        let seen = ports.borrow();
        let port = |of: u32, sends: bool| {
            seen.iter()
                .find(|port| port.node == of && port.sends == sends)
                .map(|port| port.id)
        };
        if consumer != u32::MAX
            && let (Some(output), Some(input)) = (port(node, true), port(consumer, false))
        {
            link = Some(
                core.create_object::<Link>(
                    "link-factory",
                    &properties! {
                        "link.output.port" => output.to_string(),
                        "link.input.port" => input.to_string(),
                        "object.linger" => "false"
                    },
                )
                .map_err(|error| format!("node {node} could not be linked to the consumer: {error}"))?,
            );
        } else if started.elapsed() > LINK_DEADLINE {
            return Err(format!(
                "node {node} and the consumer were not both in the daemon within {} s",
                LINK_DEADLINE.as_secs()
            ));
        }
    }
    Ok(())
}

/// The format the consumer accepts: `BGRx` or `BGRA`, any size, any rate.
fn consumer_format() -> Result<Vec<u8>, String> {
    let object = spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA
        ),
        spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1280,
                height: 800
            },
            Rectangle { width: 1, height: 1 },
            Rectangle {
                width: 8192,
                height: 8192
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 60, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: 1000, denom: 1 }
        ),
    );
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|error| format!("the consumer's format could not be written: {error:?}"))
}
