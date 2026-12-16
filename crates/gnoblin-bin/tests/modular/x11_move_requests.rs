//! An X11 client that draws its own title bar and borders asks the window manager to move or resize its window
//! (`_NET_WM_MOVERESIZE`, EWMH "Window Movement"), in a real session: the shipped binary with every bundled plugin, the session's
//! Xwayland, an X11 client over a real connection, and a virtual pointer (`zwlr_virtual_pointer_v1`) that presses and drags.
//!
//! The client acts as a toolkit does. It hears its own presses and motions, and only once the pointer has gone past a drag
//! threshold from the press with the button still down does it give up its pointer grab and send the message, naming where the
//! press went down, the action and the button.
//!
//! # Failure modes
//!
//! 1. **The window ignores the message** (#788). The window manager logged it and did nothing, so an X11 app with its own title bar
//!    could not be moved. Covered by `an_x11_window_dragged_by_its_own_title_bar_follows_the_pointer`.
//! 2. **A resize from the window's own border does nothing.** Covered by `an_x11_window_dragged_by_its_own_corner_is_resized`.
//! 3. **A resize takes the side the press is nearest, not the side the client named.** A toolkit's border can reach well inside
//!    the window, so the press alone can pick the wrong side. Covered by
//!    `an_x11_window_resized_from_the_edge_it_names_moves_that_edge_wherever_the_press_is`.

use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::client_dnd::{placed, x11_session};
use crate::desktop_windows::{rect_of, titlebar_of, window_of};
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Pointer};

/// How far the pointer must go from the press, in pixels, before the client asks for the drag: GTK's threshold.
const THRESHOLD: i32 = 8;

/// How long a wait for the X server lasts before the test fails.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How long a window must hold still to count as not moved.
const QUIET: Duration = Duration::from_millis(1500);

/// The `_NET_WM_MOVERESIZE` actions the tests send.
const MOVE: u32 = 8;
const SIZE_RIGHT: u32 = 3;
const SIZE_BOTTOMRIGHT: u32 = 4;

type Rect4 = (f64, f64, f64, f64);

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_WM_MOVERESIZE,
        _NET_WM_NAME,
        UTF8_STRING,
    }
}

/// One X11 client with one window that asks for `action` when it is dragged.
struct Mover {
    connection: RustConnection,
    root: Window,
    atoms: Atoms,
    window: Window,
    /// The `_NET_WM_MOVERESIZE` action a drag asks for.
    action: u32,
    /// While the left button is down: where it went down, in the root's coordinates.
    pressed: Option<(i16, i16)>,
    /// The messages the window has sent.
    asked: u32,
}

impl Mover {
    /// Connects to `display` and maps a `size` window named `name` (its `WM_NAME`, `_NET_WM_NAME` and both halves of its
    /// `WM_CLASS`), which hears its presses, motions and releases.
    fn map(display: &str, name: &str, size: (u16, u16), action: u32) -> Self {
        let (connection, screen) = connect(display);
        let screen = &connection.setup().roots[screen];
        let (root, white) = (screen.root, screen.white_pixel);
        let atoms = Atoms::new(&connection)
            .expect("an atom request")
            .reply()
            .expect("the atoms");
        let window = connection.generate_id().expect("a window id");
        let events = EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::STRUCTURE_NOTIFY;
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
            action,
            pressed: None,
            asked: 0,
        }
    }

    /// Handles every event the server has sent: a left press is remembered, and the first motion past [`THRESHOLD`] from it
    /// with the button still down asks for the drag, as a toolkit does.
    fn pump(&mut self) {
        while let Some(event) = self.connection.poll_for_event().expect("the X connection") {
            match event {
                Event::ButtonPress(press) if press.detail == 1 => self.pressed = Some((press.root_x, press.root_y)),
                Event::ButtonRelease(release) if release.detail == 1 => self.pressed = None,
                Event::MotionNotify(motion) => {
                    let Some(at) = self.pressed else { continue };
                    let far = (i32::from(motion.root_x) - i32::from(at.0)).abs() >= THRESHOLD
                        || (i32::from(motion.root_y) - i32::from(at.1)).abs() >= THRESHOLD;
                    if far {
                        self.pressed = None;
                        self.ask_for_drag(at);
                    }
                }
                _ => {}
            }
        }
        self.connection.flush().expect("a flush");
    }

    /// Gives up the press's pointer grab and sends `_NET_WM_MOVERESIZE` to the root window for the press at `at` with button 1,
    /// from an application (source indication 1), with the mask the EWMH prescribes.
    fn ask_for_drag(&mut self, at: (i16, i16)) {
        self.connection.ungrab_pointer(x11rb::CURRENT_TIME).expect("an ungrab");
        let place = |value: i16| u32::from_ne_bytes(i32::from(value).to_ne_bytes());
        let message = ClientMessageEvent::new(
            32,
            self.window,
            self.atoms._NET_WM_MOVERESIZE,
            [place(at.0), place(at.1), self.action, 1, 1],
        );
        self.connection
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                message,
            )
            .expect("a client message");
        self.connection.flush().expect("a flush");
        self.asked += 1;
    }
}

/// Connects to `display`, retrying while its server starts.
fn connect(display: &str) -> (RustConnection, usize) {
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

/// Presses the left button at `press`, drags by `by` in ten steps with the client handling its events between them, and
/// returns once `moving` holds (or a deadline passes) with the button still down. Returns whether `moving` held.
fn drag(
    session: &Gnoblin,
    pointer: &mut Pointer,
    client: &mut Mover,
    press: (u32, u32),
    by: (i32, i32),
    mut moving: impl FnMut(&Gnoblin) -> bool,
) -> bool {
    pointer.move_to(press.0, press.1);
    pointer.button(BTN_LEFT, true);
    for step in 1..=10 {
        let along =
            |origin: u32, total: i32| u32::try_from(i64::from(origin) + i64::from(total) * step / 10).unwrap_or(0);
        pointer.move_to(along(press.0, by.0), along(press.1, by.1));
        std::thread::sleep(Duration::from_millis(30));
        client.pump();
    }
    let deadline = Instant::now() + TIMEOUT;
    let mut held = moving(session);
    while !held && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        client.pump();
        held = moving(session);
    }
    held
}

/// Whether `rect` is `want` within a pixel on every side.
fn within_a_pixel(rect: Rect4, want: Rect4) -> bool {
    [(rect.0, want.0), (rect.1, want.1), (rect.2, want.2), (rect.3, want.3)]
        .iter()
        .all(|(one, other)| (one - other).abs() <= 1.0)
}

/// The window's rectangle once the plugin has placed it. An X11 window maps at the origin, and the plugin places it with its
/// titlebar above it in a later turn: a window still at the origin can hold there long enough on a busy machine to look placed,
/// so the window is read only once its titlebar is drawn above it.
fn settled(session: &mut Gnoblin, app: &str) -> Rect4 {
    session.wait_for(&format!("{app} has its titlebar above it"), |session| {
        let (Some(window), Some((_, bar))) = (window_of(session, app), titlebar_of(session, app)) else {
            return false;
        };
        bar < window.y
    });
    let window = placed(session, app);
    (window.x, window.y, window.width, window.height)
}

/// A point of the screen in whole logical pixels.
fn point(x: f64, y: f64) -> (u32, u32) {
    (x as u32, y as u32)
}

#[test]
fn an_x11_window_dragged_by_its_own_title_bar_follows_the_pointer() {
    // #788: the message was logged and nothing moved. The drag starts from where the press went down, so the window ends up
    // moved by the whole drag, threshold included.
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (width, height) = screen_of(&session);
    let mut client = Mover::map(&display, "x11mover", (400, 300), MOVE);
    let before = settled(&mut session, "x11mover");
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let press = point(before.0 + 60.0, before.1 + 10.0);
    let by = (90, 70);
    let want = (
        before.0 + f64::from(by.0),
        before.1 + f64::from(by.1),
        before.2,
        before.3,
    );
    let followed = drag(&session, &mut pointer, &mut client, press, by, |session| {
        rect_of(session, "x11mover").is_some_and(|rect| within_a_pixel(rect, want))
    });
    assert_eq!(client.asked, 1, "the client asked to move once");
    assert!(
        followed,
        "the window follows the pointer while the button is held: {:?}, want {want:?}",
        rect_of(&session, "x11mover")
    );
    pointer.button(BTN_LEFT, false);
    std::thread::sleep(QUIET);
    assert!(
        rect_of(&session, "x11mover").is_some_and(|rect| within_a_pixel(rect, want)),
        "the window stays where the release left it: {:?}, want {want:?}",
        rect_of(&session, "x11mover")
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn an_x11_window_dragged_by_its_own_corner_is_resized() {
    // The press is 6 pixels inside the bottom-right corner, the corner the message names: the window grows by the drag and its
    // top-left corner stays.
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (width, height) = screen_of(&session);
    let mut client = Mover::map(&display, "x11sizer", (400, 300), SIZE_BOTTOMRIGHT);
    let before = settled(&mut session, "x11sizer");
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let press = point(before.0 + before.2 - 6.0, before.1 + before.3 - 6.0);
    let by = (80, 50);
    let want = (
        before.0,
        before.1,
        before.2 + f64::from(by.0),
        before.3 + f64::from(by.1),
    );
    let resized = drag(&session, &mut pointer, &mut client, press, by, |session| {
        rect_of(session, "x11sizer").is_some_and(|rect| within_a_pixel(rect, want))
    });
    assert_eq!(client.asked, 1, "the client asked to resize once");
    assert!(
        resized,
        "the window is resized from its corner: {:?}, want {want:?}",
        rect_of(&session, "x11sizer")
    );
    pointer.button(BTN_LEFT, false);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn an_x11_window_resized_from_the_edge_it_names_moves_that_edge_wherever_the_press_is() {
    // The press is 40 pixels inside the window's left side and halfway down, where the press alone would take the left side,
    // and the message names the right side: the right side follows the pointer across, and the left side and the height stay.
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (width, height) = screen_of(&session);
    let mut client = Mover::map(&display, "x11edge", (400, 300), SIZE_RIGHT);
    let before = settled(&mut session, "x11edge");
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let press = point(before.0 + 40.0, before.1 + before.3 / 2.0);
    let by = (60, 40);
    let want = (before.0, before.1, before.2 + f64::from(by.0), before.3);
    let resized = drag(&session, &mut pointer, &mut client, press, by, |session| {
        rect_of(session, "x11edge").is_some_and(|rect| within_a_pixel(rect, want))
    });
    assert_eq!(client.asked, 1, "the client asked to resize once");
    assert!(
        resized,
        "the window is resized from the right side it named: {:?}, want {want:?}",
        rect_of(&session, "x11edge")
    );
    pointer.button(BTN_LEFT, false);
    assert!(session.exited().is_none(), "{}", session.log_text());
}
