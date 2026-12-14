//! An X11 client that drags and drops as an X11 toolkit does (XDND version 5, <https://freedesktop.org/wiki/Specifications/XDND/>),
//! over a real connection to the session's Xwayland.
//!
//! One window type does both halves:
//!
//! - **The source** takes `XdndSelection` with the time of the press it is dragged with ([`XWindow::start_drag`]). From then
//!   on each motion the press's implicit grab brings it looks for the topmost window under the pointer that is
//!   `XdndAware` and sends it `XdndEnter` and `XdndPosition`; the release sends `XdndDrop` to a target that accepted, and
//!   `XdndLeave` to one that did not. It answers a `SelectionRequest` for the selection with [`DRAGGED_TEXT`].
//! - **The target** is `XdndAware` ([`XWindow::accept_drops`]), answers `XdndPosition` with an `XdndStatus` that accepts
//!   a copy, converts the selection on `XdndDrop`, and sends `XdndFinished` once it has the data.

use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// The XDND version both halves speak.
const VERSION: u32 = 5;

/// What the source gives a target that asks for its data.
const DRAGGED_TEXT: &[u8] = b"dragged from X11";

/// How long a wait for the X server lasts before the test fails.
const TIMEOUT: Duration = Duration::from_secs(10);

// The atoms XDND names.
x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        XdndAware,
        XdndSelection,
        XdndEnter,
        XdndPosition,
        XdndStatus,
        XdndLeave,
        XdndDrop,
        XdndFinished,
        XdndActionCopy,
        XdndTypeList,
        TEXT_PLAIN: b"text/plain",
        UTF8_STRING,
        _NET_WM_NAME,
        GNOBLIN_XDND_DATA,
    }
}

/// What the window has been told and has sent, in XDND's terms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XdndLog {
    /// As a target: `XdndEnter`, `XdndPosition`, `XdndLeave` and `XdndDrop` received.
    pub enters: u32,
    pub positions: u32,
    pub leaves: u32,
    pub drops: u32,
    /// As a target: the data the drop delivered, once the selection was converted.
    pub received: Option<Vec<u8>>,
    /// As a source: the window `XdndEnter` was sent to last, `XdndStatus` that accepted, `XdndDrop` sent, the
    /// `SelectionRequest`s answered and `XdndFinished` received.
    pub entered_target: Option<Window>,
    pub accepted: u32,
    pub dropped_on: Option<Window>,
    pub requests: u32,
    pub finished: u32,
    /// The pointer's presses on the window, with the time of the last.
    pub presses: u32,
    pub press_time: u32,
}

/// One X11 client with one window.
pub struct XWindow {
    connection: RustConnection,
    root: Window,
    atoms: Atoms,
    /// The window.
    pub window: Window,
    /// What the window has been told and has sent.
    pub log: XdndLog,
    /// While the window drags: the time the drag started with.
    dragging: Option<u32>,
    /// As a target: the source window of the drag that entered it.
    drag_source: Option<Window>,
    /// Whether the window takes drops.
    target: bool,
}

impl XWindow {
    /// Connects to `display` and maps a `size` window named `name` (its `WM_NAME`, `_NET_WM_NAME` and both halves of its
    /// `WM_CLASS`), which hears the pointer's presses, motions and releases.
    pub fn map(display: &str, name: &str, size: (u16, u16)) -> Self {
        let (connection, screen) = connect(display);
        let screen = &connection.setup().roots[screen];
        let root = screen.root;
        let white = screen.white_pixel;
        let atoms = Atoms::new(&connection)
            .expect("an atom request")
            .reply()
            .expect("the atoms");
        let window = connection.generate_id().expect("a window id");
        let events = EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::PROPERTY_CHANGE;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                size.0,
                size.1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(white).event_mask(events),
            )
            .expect("a window");
        connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                name.as_bytes(),
            )
            .expect("its name");
        connection
            .change_property8(
                PropMode::REPLACE,
                window,
                atoms._NET_WM_NAME,
                atoms.UTF8_STRING,
                name.as_bytes(),
            )
            .expect("its name");
        let class = format!("{name}\0{name}\0");
        connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                class.as_bytes(),
            )
            .expect("its class");
        connection.map_window(window).expect("a map");
        connection.flush().expect("a flush");
        Self {
            connection,
            root,
            atoms,
            window,
            log: XdndLog::default(),
            dragging: None,
            drag_source: None,
            target: false,
        }
    }

    /// Makes the window a drop target: it says it speaks XDND (`XdndAware`).
    pub fn accept_drops(&mut self) {
        self.connection
            .change_property32(
                PropMode::REPLACE,
                self.window,
                self.atoms.XdndAware,
                AtomEnum::ATOM,
                &[VERSION],
            )
            .expect("XdndAware");
        self.connection.flush().expect("a flush");
        self.target = true;
    }

    /// Starts a drag of `text/plain` with the press the window was last sent, as a toolkit does when its user drags a
    /// selection: the window owns `XdndSelection` from the press's time.
    pub fn start_drag(&mut self) {
        let time = self.log.press_time;
        self.connection
            .set_selection_owner(self.window, self.atoms.XdndSelection, time)
            .expect("XdndSelection");
        self.connection
            .change_property32(
                PropMode::REPLACE,
                self.window,
                self.atoms.XdndTypeList,
                AtomEnum::ATOM,
                &[self.atoms.TEXT_PLAIN],
            )
            .expect("XdndTypeList");
        self.connection.flush().expect("a flush");
        self.dragging = Some(time);
    }

    /// Handles every event the server has sent.
    pub fn pump(&mut self) {
        while let Some(event) = self.connection.poll_for_event().expect("the X connection") {
            self.handle(event);
        }
        self.connection.flush().expect("a flush");
    }

    /// Waits, handling events, until `held` is true of the log.
    #[track_caller]
    pub fn wait_until(&mut self, what: &str, held: impl Fn(&XdndLog) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.pump();
            if held(&self.log) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the X11 window never saw {what}: {:?}",
                self.log
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::ButtonPress(press) if press.detail == 1 => {
                self.log.presses += 1;
                self.log.press_time = press.time;
            }
            Event::MotionNotify(motion) => {
                if self.dragging.is_some() {
                    self.drag_motion(motion.root_x, motion.root_y, motion.time);
                }
            }
            Event::ButtonRelease(release) if release.detail == 1 => {
                if self.dragging.take().is_some() {
                    self.drag_release(release.time);
                }
            }
            Event::ClientMessage(message) => self.client_message(&message),
            Event::SelectionRequest(request) => self.selection_request(&request),
            Event::SelectionNotify(notify) => {
                if notify.property != x11rb::NONE {
                    let reply = self
                        .connection
                        .get_property(true, self.window, notify.property, AtomEnum::ANY, 0, u32::MAX)
                        .expect("a property request")
                        .reply()
                        .expect("the dropped data");
                    self.log.received = Some(reply.value);
                } else {
                    self.log.received = Some(Vec::new());
                }
                if let Some(source) = self.drag_source {
                    self.send(
                        source,
                        self.atoms.XdndFinished,
                        [self.window, 1, self.atoms.XdndActionCopy, 0, 0],
                    );
                }
            }
            _ => {}
        }
    }

    /// The topmost `XdndAware` window under the pointer, looked for from the root down.
    fn aware_window_under_pointer(&self) -> Option<Window> {
        let mut parent = self.root;
        loop {
            let child = self
                .connection
                .query_pointer(parent)
                .expect("a pointer query")
                .reply()
                .expect("the pointer")
                .child;
            if child == x11rb::NONE {
                return None;
            }
            let aware = self
                .connection
                .get_property(false, child, self.atoms.XdndAware, AtomEnum::ATOM, 0, 1)
                .expect("a property request")
                .reply()
                .expect("XdndAware")
                .value32()
                .and_then(|mut version| version.next())
                .is_some();
            if aware {
                return Some(child);
            }
            parent = child;
        }
    }

    /// A motion of the drag: the target under the pointer is entered (the one before left) and told where the pointer is.
    fn drag_motion(&mut self, x: i16, y: i16, time: u32) {
        let under = self
            .aware_window_under_pointer()
            .filter(|window| *window != self.window);
        if under != self.log.entered_target {
            if let Some(left) = self.log.entered_target.take() {
                self.send(left, self.atoms.XdndLeave, [self.window, 0, 0, 0, 0]);
            }
            if let Some(entered) = under {
                self.send(
                    entered,
                    self.atoms.XdndEnter,
                    [self.window, VERSION << 24, self.atoms.TEXT_PLAIN, 0, 0],
                );
                self.log.entered_target = Some(entered);
            }
        }
        if let Some(target) = self.log.entered_target {
            let at = (u32::from(x as u16) << 16) | u32::from(y as u16);
            self.send(
                target,
                self.atoms.XdndPosition,
                [self.window, 0, at, time, self.atoms.XdndActionCopy],
            );
        }
    }

    /// The release that ends the drag: a target that accepted is dropped on, any other is left.
    fn drag_release(&mut self, time: u32) {
        let Some(target) = self.log.entered_target else {
            return;
        };
        if self.log.accepted > 0 {
            self.send(target, self.atoms.XdndDrop, [self.window, 0, time, 0, 0]);
            self.log.dropped_on = Some(target);
        } else {
            self.send(target, self.atoms.XdndLeave, [self.window, 0, 0, 0, 0]);
        }
    }

    fn client_message(&mut self, message: &ClientMessageEvent) {
        let data = message.data.as_data32();
        let atoms = self.atoms;
        if message.type_ == atoms.XdndStatus {
            if data[1] & 1 == 1 {
                self.log.accepted += 1;
            }
        } else if message.type_ == atoms.XdndFinished {
            self.log.finished += 1;
        } else if self.target && message.type_ == atoms.XdndEnter {
            self.log.enters += 1;
            self.drag_source = Some(data[0]);
        } else if self.target && message.type_ == atoms.XdndPosition {
            self.log.positions += 1;
            self.send(data[0], atoms.XdndStatus, [self.window, 1, 0, 0, atoms.XdndActionCopy]);
        } else if self.target && message.type_ == atoms.XdndLeave {
            self.log.leaves += 1;
        } else if self.target && message.type_ == atoms.XdndDrop {
            self.log.drops += 1;
            self.connection
                .convert_selection(
                    self.window,
                    atoms.XdndSelection,
                    atoms.TEXT_PLAIN,
                    atoms.GNOBLIN_XDND_DATA,
                    data[2],
                )
                .expect("a conversion");
        }
    }

    /// Answers a request for the dragged data.
    fn selection_request(&mut self, request: &SelectionRequestEvent) {
        self.log.requests += 1;
        let property = if request.selection == self.atoms.XdndSelection && request.target == self.atoms.TEXT_PLAIN {
            self.connection
                .change_property8(
                    PropMode::REPLACE,
                    request.requestor,
                    request.property,
                    self.atoms.TEXT_PLAIN,
                    DRAGGED_TEXT,
                )
                .expect("the data");
            request.property
        } else {
            x11rb::NONE
        };
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        };
        self.connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, notify)
            .expect("the answer");
    }

    /// Sends an XDND message of `kind` to `to`.
    fn send(&self, to: Window, kind: u32, data: [u32; 5]) {
        self.connection
            .send_event(
                false,
                to,
                EventMask::NO_EVENT,
                ClientMessageEvent::new(32, to, kind, data),
            )
            .expect("an XDND message");
    }
}

/// Connects to `display`, retrying while its server starts.
pub(super) fn connect(display: &str) -> (RustConnection, usize) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match RustConnection::connect(Some(display)) {
            Ok(connected) => return connected,
            Err(error) => {
                assert!(Instant::now() < deadline, "no X11 connection to {display}: {error}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}
