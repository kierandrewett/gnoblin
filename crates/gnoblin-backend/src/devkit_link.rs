//! The headless backend's display for the developer viewer: frames out and input in over the devkit link
//! ([`gnoblin_proto::devkit_link`]).
//!
//! A headless session the devkit starts inherits one end of a socket pair. Through it each output's finished frame goes to
//! the devkit and the devkit window's input comes back, so the devkit is the session's display the way a monitor is to the
//! hardware backend: what it shows is the frame the renderer drew for the output (the lock scene while the session is
//! locked, a secure layer as the screen shows it), read through the same copy the nested backend presents with, never the
//! capture path's masked readback.
//!
//! - **Frames.** A GPU renderer copies the frame into a dmabuf allocated on its own render node in a format the devkit
//!   said it imports ([`AnyRenderer::copy_frame_into_dmabuf`], through [`GbmPresenter`]); the software renderer, a devkit
//!   that imports none, or a buffer the devkit refused once, send the frame as RGBA bytes in a memory file
//!   ([`AnyRenderer::capture`]). Each output keeps one buffer of each kind, sized to its frame; the memory file's size is
//!   sealed (it can neither shrink nor grow), so the devkit may map it once for every frame it carries.
//! - **Fences.** A devkit that says in its hello that it waits on fences gets a GPU frame as soon as the copy into it is
//!   queued, with a sync file that signals when the copy is complete ([`DmabufPresenter::fill_fenced`]): the session does
//!   not stall on the GPU for each frame. Any other devkit, and a driver that makes no native fence, gets the buffer once
//!   the copy is complete, with no sync file.
//! - **Pacing.** An output has at most one frame on the link: until the devkit answers it shown, [`DevkitLink::awaiting`]
//!   holds the next one back, and the host keeps the output's damage meanwhile. The session draws at the devkit's rate and
//!   draws nothing while the devkit shows nothing.
//!   A devkit that reports when the desktop showed each frame ([`ToSession::Presented`]) has the frames after its first
//!   such report held for it: up to [`PRESENTATION_DEPTH`] wait, and the host's clients are told what the desktop said.
//!   A devkit that states its window's monitor refresh ([`ToSession::Refresh`]) has it as the output's refresh rate.
//! - **Input.** The devkit's keyboard, pointer and touch are devices of the session, announced when the devkit says hello
//!   and removed when the link ends; their events go to the backend's input queue like any device's.
//!
//! A link that ends (the devkit is gone) leaves an ordinary headless session: frames are no longer sent and nothing waits.
//!
//! # Failure modes first
//!
//! 1. **A frame reaches the devkit while it still reads the one before.** An output's next frame waits for the devkit's
//!    answer: `tests::a_frame_waits_for_the_last_one_to_be_shown`.
//! 2. **A GPU buffer the devkit cannot import shows nothing for good.** A refusal sends that output's frames in memory from
//!    then on: `tests::a_refused_gpu_buffer_moves_the_output_to_memory`.
//! 3. **The devkit goes away and the session waits for an answer that never comes.** The end of the link releases every
//!    output and removes the devkit's devices: `tests::the_end_of_the_link_releases_every_output`.
//! 4. **Input for an output the session does not have.** It is dropped, never attributed to another output:
//!    `tests::input_for_an_unknown_output_is_dropped`.
//! 5. **A devkit reads a GPU buffer before the copy into it is complete.** A frame goes before its copy completes only
//!    to a devkit that said it waits on fences, and then with the sync file:
//!    `tests::a_devkit_that_waits_on_fences_gets_the_sync_file_and_any_other_a_complete_buffer`.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gnoblin_proto::devkit_link::{self, Buffer, Frame, MAX_MESSAGE, ToDevkit, ToSession};
use gnoblin_types::{DeviceId, OutputId, Point, Rect, Size};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Format, Fourcc, Modifier};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::log;
use crate::nested::{DmabufPresenter, GbmPresenter};
use crate::render::renderer::AnyRenderer;
use crate::{DeviceInfo, DeviceKind, InputEvent, Output, Presentation, TouchPhase};

/// The devices the devkit's window is to the session. Numbers no headless test announces.
const KEYBOARD: DeviceId = DeviceId::new(0xdec0_0001);
const POINTER: DeviceId = DeviceId::new(0xdec0_0002);
const TOUCH: DeviceId = DeviceId::new(0xdec0_0003);

/// The largest keymap read from the devkit: tens of kilobytes is a large layout.
const MAX_KEYMAP: u64 = 4 * 1024 * 1024;

/// How many frames of one output may wait for the devkit to report them shown ([`crate::Backend::presentation_depth`]):
/// the devkit uploads a frame and answers it before the host has shown it, so the next frame is already on its way.
pub const PRESENTATION_DEPTH: usize = 4;

/// What the devkit said of the desktop showing a frame ([`ToSession::Presented`]).
struct Shown {
    time_ns: u64,
    refresh_ns: u32,
    vsync: bool,
    hardware: bool,
}

impl Shown {
    /// The frame `sequence` as the host's clients are told it was presented: at the time the desktop gave, or at the
    /// session's own reading now when the desktop gave none.
    fn presentation(self, sequence: u64) -> Presentation {
        let stated = self.time_ns != 0;
        let time = if stated {
            Duration::from_nanos(self.time_ns)
        } else {
            let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
            Duration::new(
                u64::try_from(now.tv_sec).unwrap_or(0),
                u32::try_from(now.tv_nsec).unwrap_or(0),
            )
        };
        Presentation {
            time,
            sequence,
            hardware_clock: stated && self.hardware,
            refresh: (self.refresh_ns > 0).then(|| Duration::from_nanos(u64::from(self.refresh_ns))),
            vsync: self.vsync,
        }
    }
}

/// What one output has on the link.
#[derive(Default)]
struct LinkOutput {
    /// The frame sent and not answered yet.
    awaiting: Option<u64>,
    /// Whether the devkit refused a GPU buffer of this output.
    gpu_refused: bool,
    /// The output's dmabuf, at its frame's size.
    gpu: Option<Dmabuf>,
    /// The output's memory file and its length.
    memory: Option<(std::fs::File, u64)>,
    /// The frames sent and not yet reported shown, oldest first, when the devkit reports presentation.
    in_flight: VecDeque<u64>,
}

/// The session's end of the devkit link.
pub struct DevkitLink {
    socket: OwnedFd,
    /// Set by the event loop's source when the socket is readable.
    readable: Arc<AtomicBool>,
    /// The formats the devkit imports, once it said hello.
    formats: Option<Vec<Format>>,
    /// Whether the devkit said it waits on a GPU frame's fence before reading the buffer.
    waits_on_fence: bool,
    /// Whether the devkit has reported a frame's presentation, so the frames sent from then on are reported to the host.
    reports_presentation: bool,
    /// Refresh rates the devkit stated and the backend has not applied yet.
    refreshes: Vec<(String, u32)>,
    /// Frames reported shown or dropped that the host has not been told of yet.
    presented: Vec<(OutputId, Option<Presentation>)>,
    outputs: HashMap<OutputId, LinkOutput>,
    presenter: Box<dyn DmabufPresenter>,
    sequence: u64,
    /// The link ended: nothing is sent and nothing waits.
    ended: bool,
}

impl std::fmt::Debug for DevkitLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DevkitLink")
            .field("formats", &self.formats.as_ref().map(Vec::len))
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl DevkitLink {
    /// The link on `socket`, the session's end of the devkit's pair. The devkit is told a compositor took it, and answers
    /// with its hello and its keymap.
    ///
    /// # Errors
    ///
    /// When the socket cannot be made non-blocking or the hello cannot be sent.
    pub fn new(socket: OwnedFd) -> io::Result<Self> {
        rustix::io::ioctl_fionbio(&socket, true)?;
        devkit_link::send(&socket, &ToDevkit::Hello.encode(), None)?;
        Ok(Self {
            socket,
            readable: Arc::new(AtomicBool::new(true)),
            formats: None,
            waits_on_fence: false,
            reports_presentation: false,
            refreshes: Vec::new(),
            presented: Vec::new(),
            outputs: HashMap::new(),
            presenter: Box::new(GbmPresenter::default()),
            sequence: 0,
            ended: false,
        })
    }

    /// The same link, filling GPU buffers through `presenter`: a machine with no GPU cannot allocate, so a test installs
    /// one that can.
    #[must_use]
    pub fn with_presenter(mut self, presenter: Box<dyn DmabufPresenter>) -> Self {
        self.presenter = presenter;
        self
    }

    /// Wakes the event loop when the devkit sends something.
    ///
    /// # Errors
    ///
    /// When the socket cannot be duplicated or the source cannot be inserted.
    pub fn register<S: 'static>(&self, loop_handle: &LoopHandle<'static, S>) -> io::Result<()> {
        let fd = self.socket.try_clone()?;
        let readable = Arc::clone(&self.readable);
        loop_handle
            .insert_source(Generic::new(fd, Interest::READ, Mode::Level), move |_, _, _| {
                readable.store(true, Ordering::Release);
                Ok(PostAction::Continue)
            })
            .map_err(io::Error::other)?;
        Ok(())
    }

    /// Whether output `output` has a frame on the link the devkit has not answered.
    #[must_use]
    pub fn awaiting(&self, output: OutputId) -> bool {
        !self.ended && self.outputs.get(&output).is_some_and(|link| link.awaiting.is_some())
    }

    /// Whether the link still runs.
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.ended
    }

    /// Forgets an output that is gone.
    pub fn forget(&mut self, output: OutputId) {
        self.outputs.remove(&output);
    }

    /// Reads what the devkit sent: answers release outputs, and input becomes events for `outputs`, pushed with `push`.
    pub fn pump(&mut self, outputs: &[Output], mut push: impl FnMut(InputEvent)) {
        if self.ended || !self.readable.swap(false, Ordering::AcqRel) {
            return;
        }
        let mut buffer = [0u8; MAX_MESSAGE];
        loop {
            match devkit_link::receive(&self.socket, &mut buffer) {
                Ok(Some(received)) => match ToSession::decode(&buffer[..received.length]) {
                    Ok(message) => self.take(message, received.fd, outputs, &mut push),
                    Err(devkit_link::DecodeError::Unknown(_)) => {}
                    Err(error) => log::warn!(area = "devkit", %error, "a devkit link message was dropped"),
                },
                Ok(None) => {
                    self.end(&mut push);
                    return;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    log::warn!(area = "devkit", %error, "a devkit link message was dropped");
                }
                Err(error) => {
                    log::warn!(area = "devkit", %error, "the devkit link failed");
                    self.end(&mut push);
                    return;
                }
            }
        }
    }

    /// Whether the devkit reports when it showed frames ([`ToSession::Presented`]): it has said so for one, and the
    /// frames sent since are reported to the host ([`DevkitLink::take_presented`]).
    #[must_use]
    pub fn reports_presentation(&self) -> bool {
        !self.ended && self.reports_presentation
    }

    /// The refresh rate the devkit said its window's monitor has since the last call, by output connector name and in
    /// millihertz (zero: it does not know).
    pub fn take_refreshes(&mut self) -> Vec<(String, u32)> {
        std::mem::take(&mut self.refreshes)
    }

    /// What became of the frames sent with presentation reporting since the last call, in the order each output's frames
    /// were sent: when the devkit showed it, or [`None`] for a frame it will not show.
    pub fn take_presented(&mut self) -> Vec<(OutputId, Option<Presentation>)> {
        std::mem::take(&mut self.presented)
    }

    /// Every frame still in flight will not be shown.
    fn drop_flights(&mut self) {
        for (id, link) in &mut self.outputs {
            for _ in link.in_flight.drain(..) {
                self.presented.push((*id, None));
            }
        }
    }

    /// The devkit showed frame `sequence` of output `id`. A frame sent before it is one the devkit will not report.
    fn shown_at(&mut self, id: OutputId, sequence: u64, shown: Shown) {
        self.reports_presentation = true;
        let Some(link) = self.outputs.get_mut(&id) else {
            return;
        };
        while link.in_flight.front().is_some_and(|waiting| *waiting < sequence) {
            link.in_flight.pop_front();
            self.presented.push((id, None));
        }
        if link.in_flight.front() == Some(&sequence) {
            link.in_flight.pop_front();
            self.presented.push((id, Some(shown.presentation(sequence))));
        }
    }

    /// The link ended: every output is released and the devkit's devices are removed.
    fn end(&mut self, push: &mut impl FnMut(InputEvent)) {
        if self.ended {
            return;
        }
        self.ended = true;
        // A frame the devkit never showed will not be: the host tells its clients so.
        self.drop_flights();
        self.outputs.clear();
        log::info!(
            area = "devkit",
            "the devkit link ended; the session runs on without a display"
        );
        if self.formats.is_some() {
            push(InputEvent::PointerLeave);
            for id in [KEYBOARD, POINTER, TOUCH] {
                push(InputEvent::DeviceRemoved { id });
            }
        }
    }

    /// The devkit answered frame `sequence` of output `connector`: shown, or `refused` as a GPU buffer it could not
    /// import, which sends the output's frames in memory from then on.
    fn answered(&mut self, connector: &str, sequence: u64, refused: bool, output: &impl Fn(&str) -> Option<OutputId>) {
        let Some(id) = output(connector) else {
            return;
        };
        let link = self.outputs.entry(id).or_default();
        if link.awaiting == Some(sequence) {
            link.awaiting = None;
        }
        if refused && !link.gpu_refused {
            link.gpu_refused = true;
            link.gpu = None;
            log::warn!(area = "devkit", connector = %connector, "the devkit could not import a GPU frame, so this output's frames go in memory from now on");
        }
    }

    fn take(&mut self, message: ToSession, fd: Option<OwnedFd>, outputs: &[Output], push: &mut impl FnMut(InputEvent)) {
        let output = |connector: &str| {
            outputs
                .iter()
                .find(|output| output.connector == connector)
                .map(|output| output.id)
        };
        let position = |x: f64, y: f64| {
            // A position is whole logical pixels on the seat's side.
            #[allow(clippy::cast_possible_truncation)]
            Point::new(x.floor() as i32, y.floor() as i32)
        };
        match message {
            ToSession::Hello {
                formats,
                waits_on_fence,
            } => {
                let first = self.formats.is_none();
                self.waits_on_fence = waits_on_fence;
                self.formats = Some(
                    formats
                        .into_iter()
                        .filter_map(|(code, modifier)| {
                            Fourcc::try_from(code).ok().map(|code| Format {
                                code,
                                modifier: Modifier::from(modifier),
                            })
                        })
                        .collect(),
                );
                if first {
                    for (id, name, kind) in [
                        (KEYBOARD, "Devkit keyboard", DeviceKind::Keyboard),
                        (POINTER, "Devkit pointer", DeviceKind::Mouse),
                        (TOUCH, "Devkit touch", DeviceKind::Touch),
                    ] {
                        push(InputEvent::DeviceAdded {
                            device: DeviceInfo::new(id, name, kind),
                        });
                    }
                }
            }
            ToSession::Shown { connector, sequence } => self.answered(&connector, sequence, false, &output),
            ToSession::Refused { connector, sequence } => self.answered(&connector, sequence, true, &output),
            ToSession::Keymap { size } => {
                let Some(fd) = fd else {
                    return;
                };
                match read_keymap(fd, size) {
                    Ok(keymap) => push(InputEvent::Keymap {
                        device: KEYBOARD,
                        keymap,
                    }),
                    Err(error) => log::warn!(area = "devkit", %error, "the devkit's keymap could not be read"),
                }
            }
            ToSession::Key { code, pressed } => push(InputEvent::Key {
                device: KEYBOARD,
                keycode: code,
                pressed,
            }),
            ToSession::Modifiers {
                depressed,
                latched,
                locked,
                group,
            } => push(InputEvent::Modifiers {
                device: KEYBOARD,
                depressed,
                latched,
                locked,
                group,
            }),
            ToSession::Motion { connector, x, y } => {
                if let Some(id) = output(&connector) {
                    push(InputEvent::PointerMotion {
                        device: POINTER,
                        output: id,
                        position: position(x, y),
                    });
                }
            }
            ToSession::Leave => push(InputEvent::PointerLeave),
            ToSession::Button { code, pressed } => push(InputEvent::PointerButton {
                device: POINTER,
                button: code,
                pressed,
            }),
            ToSession::Axis { horizontal, vertical } => push(InputEvent::PointerAxis {
                device: POINTER,
                horizontal,
                vertical,
            }),
            ToSession::Touch { connector, phase, x, y } => {
                if let Some(id) = output(&connector) {
                    push(InputEvent::Touch {
                        device: TOUCH,
                        output: id,
                        slot: 0,
                        position: position(x, y),
                        phase: match phase {
                            devkit_link::TouchPhase::Down => TouchPhase::Down,
                            devkit_link::TouchPhase::Motion => TouchPhase::Motion,
                            devkit_link::TouchPhase::Up => TouchPhase::Up,
                        },
                    });
                }
            }
            ToSession::Refresh { connector, refresh_mhz } => self.refreshes.push((connector, refresh_mhz)),
            ToSession::Presented {
                connector,
                sequence,
                time_ns,
                refresh_ns,
                vsync,
                hardware,
            } => {
                if let Some(id) = output(&connector) {
                    self.shown_at(
                        id,
                        sequence,
                        Shown {
                            time_ns,
                            refresh_ns,
                            vsync,
                            hardware,
                        },
                    );
                }
            }
        }
    }

    /// Sends the frame `renderer` last drew for `output`, `size` pixels, with the `damage` it drew, and holds the output's
    /// next frame until the devkit answers. Answers whether a frame went.
    pub fn present(&mut self, output: &Output, renderer: &mut AnyRenderer, size: Size, damage: &[Rect]) -> bool {
        if self.ended || self.awaiting(output.id) {
            return false;
        }
        let formats = self.formats.clone();
        let reports = self.reports_presentation;
        self.sequence = self.sequence.wrapping_add(1);
        let sequence = self.sequence;
        let link = self.outputs.entry(output.id).or_default();
        let damage = damage
            .iter()
            .map(|rect| {
                let side = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
                [rect.x, rect.y, side(rect.width), side(rect.height)]
            })
            .collect();
        let gpu = match &formats {
            Some(formats) if !link.gpu_refused && !formats.is_empty() => {
                gpu_frame(&mut *self.presenter, link, renderer, formats, size, self.waits_on_fence)
            }
            _ => None,
        };
        let sent = match gpu {
            Some((dmabuf, buffer, fence)) => {
                let size = dmabuf.size();
                let frame = Frame {
                    connector: output.connector.clone(),
                    sequence,
                    width: size.w.unsigned_abs(),
                    height: size.h.unsigned_abs(),
                    buffer,
                    damage,
                };
                dmabuf.handles().next().map(|fd| {
                    let descriptors: Vec<BorrowedFd<'_>> =
                        std::iter::once(fd).chain(fence.as_ref().map(AsFd::as_fd)).collect();
                    devkit_link::send_with(&self.socket, &ToDevkit::Frame(frame).encode(), &descriptors)
                })
            }
            None => match memory_frame(link, renderer) {
                Ok((width, height, stride)) => link.memory.as_ref().map(|(file, _)| {
                    let frame = Frame {
                        connector: output.connector.clone(),
                        sequence,
                        width,
                        height,
                        buffer: Buffer::Memory { stride },
                        damage,
                    };
                    devkit_link::send(&self.socket, &ToDevkit::Frame(frame).encode(), Some(file.as_fd()))
                }),
                Err(error) => {
                    log::warn!(area = "devkit", connector = %output.connector, %error, "a frame could not be read back for the devkit");
                    None
                }
            },
        };
        match sent {
            Some(Ok(())) => {
                link.awaiting = Some(sequence);
                if reports {
                    // The host forgets the oldest frame it waits on when it queues one beyond this depth.
                    while link.in_flight.len() >= PRESENTATION_DEPTH {
                        link.in_flight.pop_front();
                    }
                    link.in_flight.push_back(sequence);
                }
                true
            }
            Some(Err(error)) if error.kind() == io::ErrorKind::WouldBlock => false,
            Some(Err(error)) => {
                log::warn!(area = "devkit", %error, "the devkit link failed");
                self.ended = true;
                self.drop_flights();
                self.outputs.clear();
                false
            }
            None => false,
        }
    }
}

/// The output's dmabuf filled with the frame, how it is laid out, and the sync file that signals when the copy into it is
/// complete; [`None`] when no buffer could be allocated or filled (the frame then goes in memory). Only a devkit that
/// `waits_on_fence` may get a buffer whose copy is still running, with its sync file; for any other the copy is complete
/// when this returns.
fn gpu_frame(
    presenter: &mut dyn DmabufPresenter,
    link: &mut LinkOutput,
    renderer: &mut AnyRenderer,
    wanted: &[Format],
    size: Size,
    waits_on_fence: bool,
) -> Option<(Dmabuf, Buffer, Option<OwnedFd>)> {
    if !presenter.can_fill(renderer) {
        return None;
    }
    let support = renderer.dmabuf_support()?;
    let drawable = renderer.frame_copy_formats()?;
    let formats: Vec<Format> = wanted
        .iter()
        .copied()
        .filter(|format| matches!(format.code, Fourcc::Argb8888 | Fourcc::Xrgb8888) && drawable.contains(format))
        .collect();
    let current = link.gpu.as_ref().is_some_and(|dmabuf| {
        dmabuf.size().w.unsigned_abs() == size.width && dmabuf.size().h.unsigned_abs() == size.height
    });
    if !current {
        link.gpu = None;
        match presenter.allocate(support.main_device, size, &formats) {
            Ok(dmabuf) if dmabuf.num_planes() == 1 => link.gpu = Some(dmabuf),
            Ok(_) => {
                link.gpu_refused = true;
                return None;
            }
            Err(error) => {
                log::info!(area = "devkit", %error, "no GPU buffer for the devkit, so frames go in memory");
                link.gpu_refused = true;
                return None;
            }
        }
    }
    let dmabuf = link.gpu.clone()?;
    let filled = if waits_on_fence {
        presenter.fill_fenced(renderer, &dmabuf)
    } else {
        presenter.fill(renderer, &dmabuf).map(|()| None)
    };
    let fence = match filled {
        Ok(fence) => fence,
        Err(error) => {
            log::warn!(area = "devkit", %error, "a frame could not be copied into its GPU buffer, so frames go in memory");
            link.gpu_refused = true;
            link.gpu = None;
            return None;
        }
    };
    let buffer = Buffer::Gpu {
        fourcc: dmabuf.format().code as u32,
        modifier: u64::from(dmabuf.format().modifier),
        offset: dmabuf.offsets().next().unwrap_or(0),
        stride: dmabuf.strides().next().unwrap_or(0),
        fenced: fence.is_some(),
    };
    Some((dmabuf, buffer, fence))
}

/// Reads the frame back into the output's memory file: its width, height and stride.
fn memory_frame(link: &mut LinkOutput, renderer: &mut AnyRenderer) -> Result<(u32, u32, u32), String> {
    let image = renderer.capture(true).map_err(|error| error.to_string())?;
    let size = image.size();
    let stride = u32::try_from(image.stride()).map_err(|_| "a stride past u32".to_owned())?;
    let length = image.data().len() as u64;
    let fresh = match &link.memory {
        Some((_, known)) => *known != length,
        None => true,
    };
    if fresh {
        let fd = rustix::fs::memfd_create(
            c"gnoblin-devkit-frame",
            rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING,
        )
        .map_err(|error| format!("no memory file for a frame: {error}"))?;
        let file = std::fs::File::from(fd);
        file.set_len(length)
            .map_err(|error| format!("the frame's memory file cannot be sized: {error}"))?;
        // Its size is sealed, so the devkit may map it once and keep the mapping: a file that cannot shrink cannot fault a
        // reader of a page past its end.
        rustix::fs::fcntl_add_seals(&file, rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::GROW)
            .map_err(|error| format!("the frame's memory file cannot be sealed: {error}"))?;
        link.memory = Some((file, length));
    }
    if let Some((file, _)) = &link.memory {
        file.write_all_at(image.data(), 0)
            .map_err(|error| format!("the frame cannot be written: {error}"))?;
    }
    Ok((size.width, size.height, stride))
}

/// The keymap in the memory file `fd`, `size` bytes long, without its closing NUL.
fn read_keymap(fd: OwnedFd, size: u32) -> io::Result<String> {
    let file = std::fs::File::from(fd);
    let length = u64::from(size).min(MAX_KEYMAP);
    let mut bytes = vec![0u8; usize::try_from(length).map_err(io::Error::other)?];
    file.read_exact_at(&mut bytes, 0)?;
    let text = String::from_utf8(bytes).map_err(io::Error::other)?;
    Ok(text.trim_end_matches('\0').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nested::PresentRefusal;
    use gnoblin_output::DisplayMode;
    use gnoblin_types::Scale;
    use smithay::backend::allocator::dmabuf::DmabufFlags;
    use std::sync::Mutex;

    /// The test output's frame, in pixels.
    const SIZE: Size = Size::new(64, 48);

    fn output(id: u64, connector: &str) -> Output {
        Output::new(
            OutputId::new(id),
            connector,
            DisplayMode::new(64, 48, 60_000),
            Scale::IDENTITY,
        )
    }

    struct Devkit {
        socket: OwnedFd,
    }

    impl Devkit {
        fn send(&self, message: ToSession) {
            devkit_link::send(&self.socket, &message.encode(), None).expect("sent");
        }

        fn frames(&self) -> Vec<Frame> {
            self.received().into_iter().map(|(frame, _, _)| frame).collect()
        }

        /// The frames waiting on the link, each with whether a descriptor came beside it and whether a second one (the
        /// sync file) did.
        fn received(&self) -> Vec<(Frame, bool, bool)> {
            rustix::io::ioctl_fionbio(&self.socket, true).expect("non-blocking");
            let mut buffer = [0u8; MAX_MESSAGE];
            let mut frames = Vec::new();
            while let Ok(Some(received)) = devkit_link::receive(&self.socket, &mut buffer) {
                if let Ok(ToDevkit::Frame(frame)) = ToDevkit::decode(&buffer[..received.length]) {
                    frames.push((frame, received.fd.is_some(), received.fence.is_some()));
                }
            }
            frames
        }
    }

    /// A presenter with no GPU behind it: a buffer is a memory file, a fill writes nothing, and a fenced fill answers a
    /// memory file in place of the sync file. It records each fill, `true` for a fenced one.
    struct StandIn {
        fills: Arc<Mutex<Vec<bool>>>,
    }

    impl DmabufPresenter for StandIn {
        fn can_fill(&self, _renderer: &mut AnyRenderer) -> bool {
            true
        }

        fn allocate(&mut self, _device: Option<u64>, size: Size, formats: &[Format]) -> Result<Dmabuf, PresentRefusal> {
            let format = formats
                .first()
                .ok_or_else(|| PresentRefusal::Allocation("no format".to_owned()))?;
            let plane = rustix::fs::memfd_create(c"plane", rustix::fs::MemfdFlags::CLOEXEC)
                .map_err(|error| PresentRefusal::Allocation(error.to_string()))?;
            let side = |value: u32| i32::try_from(value).unwrap_or(0);
            let mut builder = Dmabuf::builder(
                (side(size.width), side(size.height)),
                format.code,
                format.modifier,
                DmabufFlags::empty(),
            );
            assert!(builder.add_plane(plane, 0, size.width * 4));
            builder
                .build()
                .ok_or_else(|| PresentRefusal::Allocation("a buffer needs a plane".to_owned()))
        }

        fn fill(&mut self, _renderer: &mut AnyRenderer, _buffer: &Dmabuf) -> Result<(), PresentRefusal> {
            self.fills.lock().expect("the fills").push(false);
            Ok(())
        }

        fn fill_fenced(
            &mut self,
            _renderer: &mut AnyRenderer,
            _buffer: &Dmabuf,
        ) -> Result<Option<OwnedFd>, PresentRefusal> {
            self.fills.lock().expect("the fills").push(true);
            let fence =
                rustix::fs::memfd_create(c"fence", rustix::fs::MemfdFlags::CLOEXEC).expect("a stand-in sync file");
            Ok(Some(fence))
        }
    }

    fn linked() -> (DevkitLink, Devkit) {
        let (devkit, session) = devkit_link::pair().expect("a pair");
        (DevkitLink::new(session).expect("a link"), Devkit { socket: devkit })
    }

    fn renderer() -> AnyRenderer {
        AnyRenderer::new(crate::render::renderer::RendererKind::Software, SIZE).expect("a software renderer")
    }

    fn pump(link: &mut DevkitLink, outputs: &[Output]) -> Vec<InputEvent> {
        let mut events = Vec::new();
        link.readable.store(true, Ordering::Release);
        link.pump(outputs, |event| events.push(event));
        events
    }

    #[test]
    fn a_frame_waits_for_the_last_one_to_be_shown() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        devkit.send(ToSession::Hello {
            formats: Vec::new(),
            waits_on_fence: false,
        });
        pump(&mut link, &outputs);
        let mut renderer = renderer();
        assert!(
            link.present(&outputs[0], &mut renderer, SIZE, &[]),
            "the first frame goes"
        );
        assert!(link.awaiting(outputs[0].id));
        assert!(!link.present(&outputs[0], &mut renderer, SIZE, &[]), "the second waits");
        let frames = devkit.frames();
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!((frames[0].width, frames[0].height), (64, 48));
        assert!(matches!(frames[0].buffer, Buffer::Memory { stride } if stride >= 64 * 4));
        devkit.send(ToSession::Shown {
            connector: "HEADLESS-1".to_owned(),
            sequence: frames[0].sequence,
        });
        pump(&mut link, &outputs);
        assert!(!link.awaiting(outputs[0].id));
        assert!(
            link.present(&outputs[0], &mut renderer, SIZE, &[]),
            "the next frame goes once it was shown"
        );
    }

    #[test]
    fn a_memory_frame_comes_in_a_file_whose_size_is_sealed() {
        // The devkit maps the file once and reads every later frame through that mapping, which is safe only while the
        // file can neither shrink under it nor be swapped for one of another size.
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        devkit.send(ToSession::Hello {
            formats: Vec::new(),
            waits_on_fence: false,
        });
        pump(&mut link, &outputs);
        let mut renderer = renderer();
        assert!(link.present(&outputs[0], &mut renderer, SIZE, &[]));
        let mut buffer = [0u8; MAX_MESSAGE];
        // The link's own hello comes first and carries no file.
        let file = loop {
            let received = devkit_link::receive(&devkit.socket, &mut buffer)
                .expect("received")
                .expect("a message");
            if let Ok(ToDevkit::Frame(_)) = ToDevkit::decode(&buffer[..received.length]) {
                break received.fd.expect("the frame's memory file");
            }
        };
        let seals = rustix::fs::fcntl_get_seals(&file).expect("its seals");
        assert!(
            seals.contains(rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::GROW),
            "{seals:?}"
        );
    }

    #[test]
    fn a_refused_gpu_buffer_moves_the_output_to_memory() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        devkit.send(ToSession::Hello {
            formats: vec![(Fourcc::Xrgb8888 as u32, 0)],
            waits_on_fence: false,
        });
        pump(&mut link, &outputs);
        let mut renderer = renderer();
        assert!(link.present(&outputs[0], &mut renderer, SIZE, &[]));
        let sequence = devkit.frames()[0].sequence;
        devkit.send(ToSession::Refused {
            connector: "HEADLESS-1".to_owned(),
            sequence,
        });
        pump(&mut link, &outputs);
        assert!(link.outputs[&outputs[0].id].gpu_refused);
        assert!(!link.awaiting(outputs[0].id), "a refusal answers the frame");
        assert!(link.present(&outputs[0], &mut renderer, SIZE, &[]));
        assert!(matches!(devkit.frames()[0].buffer, Buffer::Memory { .. }));
    }

    #[test]
    fn a_devkit_that_waits_on_fences_gets_the_sync_file_and_any_other_a_complete_buffer() {
        // The stand-in fills nothing on a GPU, but the link chooses a GPU buffer only for a renderer that writes into one:
        // Vulkan does, on a software driver too.
        let Ok(mut renderer) = AnyRenderer::new(crate::render::renderer::RendererKind::Vulkan, SIZE) else {
            println!("skipping: this machine cannot create the Vulkan renderer");
            return;
        };
        for waits_on_fence in [true, false] {
            let (link, devkit) = linked();
            let fills = Arc::new(Mutex::new(Vec::new()));
            let mut link = link.with_presenter(Box::new(StandIn {
                fills: Arc::clone(&fills),
            }));
            let outputs = [output(1, "HEADLESS-1")];
            devkit.send(ToSession::Hello {
                formats: vec![(Fourcc::Xrgb8888 as u32, 0)],
                waits_on_fence,
            });
            pump(&mut link, &outputs);
            assert!(link.present(&outputs[0], &mut renderer, SIZE, &[]));
            let frames = devkit.received();
            assert_eq!(frames.len(), 1, "{frames:?}");
            let (frame, buffer, fence) = &frames[0];
            assert!(
                matches!(frame.buffer, Buffer::Gpu { fenced, .. } if fenced == waits_on_fence),
                "a fenced frame only to a devkit that waits on fences: {frame:?}"
            );
            assert!(*buffer, "the dmabuf comes beside the frame");
            assert_eq!(*fence, waits_on_fence, "the sync file comes beside a fenced frame only");
            assert_eq!(
                *fills.lock().expect("the fills"),
                vec![waits_on_fence],
                "a devkit that does not wait gets a buffer whose copy is complete"
            );
        }
    }

    #[test]
    fn the_end_of_the_link_releases_every_output() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        devkit.send(ToSession::Hello {
            formats: Vec::new(),
            waits_on_fence: false,
        });
        let added = pump(&mut link, &outputs);
        assert_eq!(
            added
                .iter()
                .filter(|event| matches!(event, InputEvent::DeviceAdded { .. }))
                .count(),
            3,
            "the devkit's keyboard, pointer and touch: {added:?}"
        );
        let mut renderer = renderer();
        assert!(link.present(&outputs[0], &mut renderer, SIZE, &[]));
        drop(devkit);
        let removed = pump(&mut link, &outputs);
        assert!(!link.is_open());
        assert!(!link.awaiting(outputs[0].id));
        assert_eq!(
            removed
                .iter()
                .filter(|event| matches!(event, InputEvent::DeviceRemoved { .. }))
                .count(),
            3,
            "{removed:?}"
        );
        assert!(
            !link.present(&outputs[0], &mut renderer, SIZE, &[]),
            "nothing goes on an ended link"
        );
    }

    #[test]
    fn input_for_an_unknown_output_is_dropped() {
        let (mut link, devkit) = linked();
        let outputs = [output(4, "HEADLESS-1")];
        devkit.send(ToSession::Hello {
            formats: Vec::new(),
            waits_on_fence: false,
        });
        pump(&mut link, &outputs);
        devkit.send(ToSession::Motion {
            connector: "HEADLESS-9".to_owned(),
            x: 1.0,
            y: 1.0,
        });
        devkit.send(ToSession::Motion {
            connector: "HEADLESS-1".to_owned(),
            x: 10.7,
            y: 3.2,
        });
        devkit.send(ToSession::Key {
            code: 125,
            pressed: true,
        });
        let events = pump(&mut link, &outputs);
        assert_eq!(
            events,
            vec![
                InputEvent::PointerMotion {
                    device: POINTER,
                    output: OutputId::new(4),
                    position: Point::new(10, 3),
                },
                InputEvent::Key {
                    device: KEYBOARD,
                    keycode: 125,
                    pressed: true,
                },
            ]
        );
    }

    /// Sends the output's next frame, which the devkit answers shown, and returns its sequence.
    fn frame_shown(link: &mut DevkitLink, devkit: &Devkit, outputs: &[Output], renderer: &mut AnyRenderer) -> u64 {
        assert!(link.present(&outputs[0], renderer, SIZE, &[]), "the frame goes");
        let sequence = devkit.frames().last().expect("the frame on the link").sequence;
        devkit.send(ToSession::Shown {
            connector: outputs[0].connector.clone(),
            sequence,
        });
        pump(link, outputs);
        sequence
    }

    fn presented(sequence: u64, time_ns: u64) -> ToSession {
        ToSession::Presented {
            connector: "HEADLESS-1".to_owned(),
            sequence,
            time_ns,
            refresh_ns: 6_944_444,
            vsync: true,
            hardware: true,
        }
    }

    fn hello(link: &mut DevkitLink, devkit: &Devkit, outputs: &[Output]) {
        devkit.send(ToSession::Hello {
            formats: Vec::new(),
            waits_on_fence: false,
        });
        pump(link, outputs);
    }

    #[test]
    fn a_frame_is_reported_with_the_time_and_refresh_the_devkit_gives() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        hello(&mut link, &devkit, &outputs);
        let mut renderer = renderer();
        assert!(
            !link.reports_presentation(),
            "a devkit that has said nothing of presentation reports none"
        );

        // The devkit's first report says it reports; a frame sent before it is not one the host waits on.
        let first = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        devkit.send(presented(first, 1_000_000_000));
        pump(&mut link, &outputs);
        assert!(link.reports_presentation());
        assert!(
            link.take_presented().is_empty(),
            "the first frame was stamped when it was sent"
        );

        let second = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        assert!(
            link.take_presented().is_empty(),
            "a frame waits for the devkit's report"
        );
        devkit.send(presented(second, 5_000_000_000));
        pump(&mut link, &outputs);
        assert_eq!(
            link.take_presented(),
            vec![(
                OutputId::new(1),
                Some(Presentation {
                    time: Duration::from_secs(5),
                    sequence: second,
                    hardware_clock: true,
                    refresh: Some(Duration::from_nanos(6_944_444)),
                    vsync: true,
                })
            )],
            "the time, the refresh period and the flags the desktop gave"
        );
    }

    #[test]
    fn a_report_with_no_time_is_read_on_the_sessions_own_clock() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        hello(&mut link, &devkit, &outputs);
        let mut renderer = renderer();
        let first = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        devkit.send(presented(first, 0));
        pump(&mut link, &outputs);
        let second = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        let before = Shown {
            time_ns: 0,
            refresh_ns: 0,
            vsync: false,
            hardware: false,
        }
        .presentation(0)
        .time;
        devkit.send(presented(second, 0));
        pump(&mut link, &outputs);
        let reported = link.take_presented();
        let [(_, Some(shown))] = reported.as_slice() else {
            panic!("one frame, shown: {reported:?}");
        };
        assert!(shown.time >= before, "a reading taken after the frame was sent");
        assert!(
            !shown.hardware_clock,
            "a reading of the session's clock is not the display's"
        );
    }

    #[test]
    fn a_frame_the_devkit_skips_is_reported_as_not_shown() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        hello(&mut link, &devkit, &outputs);
        let mut renderer = renderer();
        let first = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        devkit.send(presented(first, 1_000_000_000));
        pump(&mut link, &outputs);
        let second = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        let third = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        // The devkit's paint showed the third frame and never the second.
        devkit.send(presented(third, 7_000_000_000));
        pump(&mut link, &outputs);
        let reported = link.take_presented();
        assert_eq!(reported.len(), 2, "{reported:?}");
        assert_eq!(reported[0], (OutputId::new(1), None), "frame {second} was never shown");
        assert!(matches!(reported[1], (_, Some(shown)) if shown.sequence == third));
    }

    #[test]
    fn the_end_of_the_link_drops_the_frames_still_waiting_to_be_reported() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        hello(&mut link, &devkit, &outputs);
        let mut renderer = renderer();
        let first = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        devkit.send(presented(first, 1_000_000_000));
        pump(&mut link, &outputs);
        let _second = frame_shown(&mut link, &devkit, &outputs, &mut renderer);
        drop(devkit);
        pump(&mut link, &outputs);
        assert_eq!(link.take_presented(), vec![(OutputId::new(1), None)]);
        assert!(!link.reports_presentation(), "an ended link reports nothing");
    }

    #[test]
    fn the_refresh_the_devkit_states_is_kept_for_the_backend() {
        let (mut link, devkit) = linked();
        let outputs = [output(1, "HEADLESS-1")];
        hello(&mut link, &devkit, &outputs);
        devkit.send(ToSession::Refresh {
            connector: "HEADLESS-1".to_owned(),
            refresh_mhz: 143_981,
        });
        pump(&mut link, &outputs);
        assert_eq!(link.take_refreshes(), vec![("HEADLESS-1".to_owned(), 143_981)]);
        assert!(link.take_refreshes().is_empty(), "each statement is taken once");
    }
}
