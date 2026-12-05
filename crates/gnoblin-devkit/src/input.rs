//! The EI sender: the devkit's input to the session.
//!
//! The session hands out a one-shot EIS socket for a remote desktop session the devkit granted itself (`remote.grant`,
//! `remote.connect`, [`crate::link::DevkitLink::connect_input`]). This is the client end, after mutter devkit's
//! `mdk-ei.c`: it binds every capability the seat offers and sends, on the devices the session creates for them,
//!
//! - absolute pointer motion in the session's layout coordinates (logical pixels, the place `output.x`/`output.y` of the
//!   graph name), which is how a position in a viewer window becomes a position on its output;
//! - buttons and keys as evdev codes, which is what a Wayland seat reports on the host too;
//! - smooth scroll in logical pixels, discrete scroll in 120ths of a detent, and the end of a scroll;
//! - touch points by id.
//!
//! Each device starts emulating once and then sends a frame per event group: a sender that started a sequence for every
//! event stops being heard. Every send answers whether a device took it; input sent before the devices resume, or after
//! the session ended the connection, is dropped.

use std::collections::HashMap;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;

use reis::{PendingRequestResult, ei};

/// The name the devkit's EI context gives the session.
const CONTEXT_NAME: &str = "gnoblin-devkit";

/// The protocol interface names of the devices' capabilities.
const POINTER_ABSOLUTE: &str = "ei_pointer_absolute";
const BUTTON: &str = "ei_button";
const SCROLL: &str = "ei_scroll";
const KEYBOARD: &str = "ei_keyboard";
const TOUCHSCREEN: &str = "ei_touchscreen";

/// One device the session created on the devkit's seat.
struct SenderDevice {
    wire: ei::Device,
    interfaces: HashMap<String, reis::Object>,
    /// The serial of its last resume, while it is resumed.
    resumed: Option<u32>,
    /// Whether this device's emulation sequence was started.
    emulating: bool,
}

/// The client end of the devkit's EIS connection.
pub struct EiSender {
    context: ei::Context,
    serial: u32,
    seats: Vec<(ei::Seat, u64)>,
    devices: Vec<SenderDevice>,
    sequence: u32,
    ended: Option<String>,
}

impl std::fmt::Debug for EiSender {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EiSender")
            .field("devices", &self.devices.len())
            .field("ready", &self.is_ready())
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl EiSender {
    /// Connects to the EIS socket at `path` and completes the handshake as a sender.
    ///
    /// # Errors
    ///
    /// The connection's or the handshake's error.
    pub fn connect(path: &Path) -> std::io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        let context = ei::Context::new(stream)?;
        let handshake =
            reis::handshake::ei_handshake_blocking(&context, CONTEXT_NAME, ei::handshake::ContextType::Sender)
                .map_err(|error| std::io::Error::other(format!("the EI handshake failed: {error}")))?;
        let mut sender = Self {
            context,
            serial: handshake.serial,
            seats: Vec::new(),
            devices: Vec::new(),
            sequence: 0,
            ended: None,
        };
        sender.pump();
        Ok(sender)
    }

    /// The socket, for a poll that wakes when the session sent something.
    #[must_use]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.context.as_fd()
    }

    /// Reads and answers everything the session sent: the seat and its capabilities (bound as they are complete), the
    /// devices and their resumes, pings, and the end of the connection.
    ///
    /// One read drains the socket: reis answers the bytes it read, 0 when nothing was waiting, and `UnexpectedEof` when
    /// the session closed the socket. A `disconnected` event read before that names the reason and replaces the bare end.
    pub fn pump(&mut self) {
        match self.context.read() {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                if self.ended.is_none() {
                    self.ended = Some("the session closed the EI connection".to_owned());
                }
            }
            Err(error) => {
                self.ended = Some(format!("the EI connection failed: {error}"));
            }
        }
        while let Some(pending) = self.context.pending_event() {
            match pending {
                PendingRequestResult::Request(event) => self.dispatch(event),
                PendingRequestResult::ParseError(error) => {
                    self.ended = Some(format!("the session sent an EI event that does not parse: {error}"));
                }
                PendingRequestResult::InvalidObject(object) => {
                    self.ended = Some(format!("the session sent an EI event for an unknown object {object}"));
                }
            }
        }
        let _ = self.context.flush();
    }

    /// Whether a device has resumed, so input is heard.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.devices.iter().any(|device| device.resumed.is_some())
    }

    /// Why the connection is over, once it is.
    #[must_use]
    pub fn ended(&self) -> Option<&str> {
        self.ended.as_deref()
    }

    /// Moves the pointer to `(x, y)` in the layout's logical coordinates.
    pub fn motion_absolute(&mut self, x: f64, y: f64) -> bool {
        self.send::<ei::PointerAbsolute>(POINTER_ABSOLUTE, |pointer| pointer.motion_absolute(x as f32, y as f32))
    }

    /// Presses or releases the evdev button `code`.
    pub fn button(&mut self, code: u32, pressed: bool) -> bool {
        let state = if pressed {
            ei::button::ButtonState::Press
        } else {
            ei::button::ButtonState::Released
        };
        self.send::<ei::Button>(BUTTON, |button| button.button(code, state))
    }

    /// Scrolls by `(dx, dy)` logical pixels.
    pub fn scroll(&mut self, dx: f64, dy: f64) -> bool {
        self.send::<ei::Scroll>(SCROLL, |scroll| scroll.scroll(dx as f32, dy as f32))
    }

    /// Scrolls by `(dx, dy)` 120ths of a wheel detent.
    pub fn scroll_discrete(&mut self, dx: i32, dy: i32) -> bool {
        self.send::<ei::Scroll>(SCROLL, |scroll| scroll.scroll_discrete(dx, dy))
    }

    /// Ends a smooth scroll on the axes named.
    pub fn scroll_stop(&mut self, horizontal: bool, vertical: bool) -> bool {
        self.send::<ei::Scroll>(SCROLL, |scroll| {
            scroll.scroll_stop(u32::from(horizontal), u32::from(vertical), 0);
        })
    }

    /// Presses or releases the evdev key `code`.
    pub fn key(&mut self, code: u32, pressed: bool) -> bool {
        let state = if pressed {
            ei::keyboard::KeyState::Press
        } else {
            ei::keyboard::KeyState::Released
        };
        self.send::<ei::Keyboard>(KEYBOARD, |keyboard| keyboard.key(code, state))
    }

    /// Puts touch point `id` down at `(x, y)` in the layout's logical coordinates.
    pub fn touch_down(&mut self, id: u32, x: f64, y: f64) -> bool {
        self.send::<ei::Touchscreen>(TOUCHSCREEN, |touch| touch.down(id, x as f32, y as f32))
    }

    /// Moves touch point `id` to `(x, y)`.
    pub fn touch_motion(&mut self, id: u32, x: f64, y: f64) -> bool {
        self.send::<ei::Touchscreen>(TOUCHSCREEN, |touch| touch.motion(id, x as f32, y as f32))
    }

    /// Lifts touch point `id`.
    pub fn touch_up(&mut self, id: u32) -> bool {
        self.send::<ei::Touchscreen>(TOUCHSCREEN, |touch| touch.up(id))
    }

    /// Sends one event on the resumed device that has `interface`, started and framed.
    fn send<T: reis::Interface>(&mut self, interface: &str, event: impl FnOnce(&T)) -> bool {
        if self.ended.is_some() {
            return false;
        }
        let Some(device) = self
            .devices
            .iter_mut()
            .find(|device| device.resumed.is_some() && device.interfaces.contains_key(interface))
        else {
            return false;
        };
        let Some(object) = device
            .interfaces
            .get(interface)
            .and_then(|object| object.clone().downcast::<T>())
        else {
            return false;
        };
        let serial = device.resumed.unwrap_or(self.serial);
        if !device.emulating {
            self.sequence = self.sequence.wrapping_add(1);
            device.wire.start_emulating(serial, self.sequence);
            device.emulating = true;
        }
        event(&object);
        device.wire.frame(serial, now_microseconds());
        let _ = self.context.flush();
        true
    }

    fn dispatch(&mut self, event: ei::Event) {
        match event {
            ei::Event::Connection(_, ei::connection::Event::Seat { seat }) => self.seats.push((seat, 0)),
            ei::Event::Connection(
                _,
                ei::connection::Event::Disconnected {
                    reason, explanation, ..
                },
            ) => {
                self.ended = Some(format!(
                    "the session ended the EI connection ({reason:?}): {}",
                    explanation.unwrap_or_default()
                ));
            }
            ei::Event::Connection(_, ei::connection::Event::Ping { ping }) => ping.done(u64::from(self.serial)),
            ei::Event::Seat(seat, ei::seat::Event::Capability { mask, .. }) => {
                if let Some((_, offered)) = self.seats.iter_mut().find(|(held, _)| *held == seat) {
                    *offered |= mask;
                }
            }
            ei::Event::Seat(seat, ei::seat::Event::Done) => {
                // Every capability the seat offers: the devkit sends whatever input the session granted.
                if let Some((held, offered)) = self.seats.iter().find(|(held, _)| *held == seat) {
                    held.bind(*offered);
                }
            }
            ei::Event::Seat(seat, ei::seat::Event::Destroyed { .. }) => {
                self.seats.retain(|(held, _)| *held != seat);
            }
            ei::Event::Seat(_, ei::seat::Event::Device { device }) => self.devices.push(SenderDevice {
                wire: device,
                interfaces: HashMap::new(),
                resumed: None,
                emulating: false,
            }),
            ei::Event::Device(device, event) => {
                let Some(entry) = self.devices.iter_mut().find(|entry| entry.wire == device) else {
                    return;
                };
                match event {
                    ei::device::Event::Interface { object } => {
                        entry.interfaces.insert(object.interface().to_owned(), object);
                    }
                    ei::device::Event::Resumed { serial } => {
                        entry.resumed = Some(serial);
                        entry.emulating = false;
                        self.serial = serial;
                    }
                    ei::device::Event::Paused { serial } => {
                        entry.resumed = None;
                        entry.emulating = false;
                        self.serial = serial;
                    }
                    ei::device::Event::Destroyed { serial } => {
                        self.serial = serial;
                        self.devices.retain(|held| held.wire != device);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The monotonic clock in microseconds, the time EI frames carry.
fn now_microseconds() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    u64::try_from(now.tv_sec)
        .unwrap_or(0)
        .saturating_mul(1_000_000)
        .saturating_add(u64::try_from(now.tv_nsec).unwrap_or(0) / 1_000)
}
