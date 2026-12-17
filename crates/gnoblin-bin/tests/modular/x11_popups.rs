//! X11 menus and tooltips (override-redirect windows) under the bundled plugins: the shipped binary with every bundled plugin
//! running, the session's own Xwayland, an X11 client that maps a window and then override-redirect windows the way a toolkit
//! maps a menu or a tooltip, and a real pointer (`zwlr_virtual_pointer_v1`).
//!
//! What is asserted is what a person sees and what the X11 client is told: the colour the session draws where the menu is
//! (copied with `wlr-screencopy`), the X events the menu gets (entered, motion, press), that the window the person was using
//! keeps the keyboard, and that the plugins are given no window for the menu. They are skipped, with the reason printed, on a
//! machine with no `Xwayland` on `PATH`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, StackMode, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::bundled_plugins::FOUR;
use crate::client_dnd::{placed, x11_session, x11_session_with};
use crate::desktop_windows::{wait_focused, window_of};
use crate::screen_of;
use crate::support::frames::FrameRecorder;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Pointer, Typist};
use crate::support::{flag_of, snapshot};
use crate::xdnd::connect;

/// The colours the client's windows are filled with, as `0xRRGGBB`: the X server's default visual is true colour.
const GREEN: u32 = 0x00_ff_00;
const RED: u32 = 0xff_00_00;
const BLUE: u32 = 0x00_00_ff;

/// The application the client's own window is for.
const APP: &str = "x11-menus";

/// The evdev codes of the 1 and 2 keys, which with Super show the workspace of that number.
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;

/// How long a wait for the X server lasts before the test fails.
const TIMEOUT: Duration = Duration::from_secs(10);

/// What the X server sent one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heard {
    /// The pointer entered it.
    Enter,
    /// The pointer moved over it, to this point of the window.
    Motion(i16, i16),
    /// A button was pressed on it.
    Press,
    /// It was given the X input focus.
    Focus,
}

impl Heard {
    /// Whether this is a motion to `x`, `y` of the window, to a pixel: the virtual pointer's absolute place is scaled to the
    /// output, which can land it a pixel short.
    fn is_motion_to(self, x: i16, y: i16) -> bool {
        matches!(self, Self::Motion(at_x, at_y) if (at_x - x).abs() <= 1 && (at_y - y).abs() <= 1)
    }
}

/// One X11 client: a window of its own and the override-redirect windows it maps over the screen.
struct XApp {
    connection: RustConnection,
    root: Window,
    /// Every event, with the window it was for.
    heard: Vec<(Window, Heard)>,
}

impl XApp {
    fn connect(display: &str) -> Self {
        let (connection, screen) = connect(display);
        let root = connection.setup().roots[screen].root;
        Self {
            connection,
            root,
            heard: Vec::new(),
        }
    }

    /// Makes a window filled with `colour` at `rect` on the X root (`x`, `y`, `width`, `height`) and maps it: an override-redirect
    /// one is raised as it maps, as a toolkit maps a menu, and a managed one is named `APP`.
    fn map(&mut self, rect: (i16, i16, u16, u16), colour: u32, override_redirect: bool) -> Window {
        let window = self.connection.generate_id().expect("a window id");
        let events = EventMask::ENTER_WINDOW
            | EventMask::POINTER_MOTION
            | EventMask::BUTTON_PRESS
            | EventMask::FOCUS_CHANGE
            | EventMask::STRUCTURE_NOTIFY;
        self.connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                self.root,
                rect.0,
                rect.1,
                rect.2,
                rect.3,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .background_pixel(colour)
                    .event_mask(events)
                    .override_redirect(u32::from(override_redirect)),
            )
            .expect("a window");
        if override_redirect {
            self.connection
                .configure_window(window, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))
                .expect("a raise");
        } else {
            self.connection
                .change_property8(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_NAME,
                    AtomEnum::STRING,
                    APP.as_bytes(),
                )
                .expect("its name");
            let class = format!("{APP}\0{APP}\0");
            self.connection
                .change_property8(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_CLASS,
                    AtomEnum::STRING,
                    class.as_bytes(),
                )
                .expect("its class");
        }
        self.connection.map_window(window).expect("a map");
        self.connection.flush().expect("a flush");
        window
    }

    /// Moves a window to `x`, `y` on the root.
    fn move_to(&mut self, window: Window, x: i32, y: i32) {
        self.connection
            .configure_window(window, &ConfigureWindowAux::new().x(x).y(y))
            .expect("a move");
        self.connection.flush().expect("a flush");
    }

    /// Raises a window over its siblings.
    fn raise(&mut self, window: Window) {
        self.connection
            .configure_window(window, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))
            .expect("a raise");
        self.connection.flush().expect("a flush");
    }

    fn unmap(&mut self, window: Window) {
        self.connection.unmap_window(window).expect("an unmap");
        self.connection.flush().expect("a flush");
    }

    /// Where a window's top left corner is on the root, as the X server has it.
    fn position(&self, window: Window) -> (i32, i32) {
        let at = self
            .connection
            .translate_coordinates(window, self.root, 0, 0)
            .expect("a translation")
            .reply()
            .expect("the position");
        (i32::from(at.dst_x), i32::from(at.dst_y))
    }

    /// The window that has the X input focus.
    fn focus(&self) -> Window {
        self.connection
            .get_input_focus()
            .expect("a focus request")
            .reply()
            .expect("the focus")
            .focus
    }

    fn pump(&mut self) {
        while let Some(event) = self.connection.poll_for_event().expect("the X connection") {
            let heard = match event {
                Event::EnterNotify(enter) => Some((enter.event, Heard::Enter)),
                Event::MotionNotify(motion) => Some((motion.event, Heard::Motion(motion.event_x, motion.event_y))),
                Event::ButtonPress(press) if press.detail == 1 => Some((press.event, Heard::Press)),
                Event::FocusIn(focus) => Some((focus.event, Heard::Focus)),
                _ => None,
            };
            self.heard.extend(heard);
        }
    }

    /// Waits, reading events, until `window` has been sent an event `held` is true of.
    #[track_caller]
    fn wait_heard(&mut self, what: &str, window: Window, held: impl Fn(Heard) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.pump();
            if self.heard.iter().any(|(to, heard)| *to == window && held(*heard)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the X11 client never heard {what}: {:?}",
                self.heard
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether `window` has been sent an event `held` is true of.
    fn has_heard(&mut self, window: Window, held: impl Fn(Heard) -> bool) -> bool {
        self.pump();
        self.heard.iter().any(|(to, heard)| *to == window && held(*heard))
    }
}

/// The colours the session draws at fixed points, read from every frame it draws.
struct Colours {
    latest: Arc<Mutex<Vec<Option<u32>>>>,
    _recorder: FrameRecorder<()>,
}

impl Colours {
    fn watch(session: &Gnoblin, points: Vec<(i32, i32)>) -> Self {
        let latest = Arc::new(Mutex::new(vec![None; points.len()]));
        let written = Arc::clone(&latest);
        let recorder = FrameRecorder::start(&session.wayland(), move |shot| {
            let colours = points.iter().map(|(x, y)| shot.pixel(*x, *y)).collect();
            *written.lock().expect("the colours") = colours;
        });
        Self {
            latest,
            _recorder: recorder,
        }
    }

    /// The colour at the point `index` in the last frame drawn.
    fn at(&self, index: usize) -> Option<u32> {
        self.latest.lock().expect("the colours")[index]
    }

    /// Waits until the session draws `colour` at the point `index`, or (with `drawn` false) anything else.
    #[track_caller]
    fn wait(&self, session: &mut Gnoblin, what: &str, index: usize, colour: u32, drawn: bool) {
        session.wait_for(what, |_| (self.at(index) == Some(colour)) == drawn);
    }
}

/// The number of window nodes the plugins are given.
fn windows(session: &Gnoblin) -> usize {
    snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "window")
        .count()
}

/// Whether the plugins see a popup surface under the window of `APP`.
fn has_popup(session: &Gnoblin) -> bool {
    let nodes = snapshot(&session.ipc());
    let Some(window) = nodes.iter().find(|node| node.class == "window" && node.app_id == APP) else {
        return false;
    };
    nodes.iter().any(|node| {
        node.class == "surface"
            && node.parent == window.id
            && node
                .props
                .iter()
                .any(|prop| prop.key == "role" && prop.value_text == "popup")
    })
}

/// A session with the client's own window mapped, placed and focused, and where the window is on the root. The window asks for a
/// place clear of the bar along the top, and the place is read once the X server and the tree agree on it: the plugins may place
/// a new window a turn or more after it maps.
fn one_window(display: &str, session: &mut Gnoblin) -> (XApp, Window, (i32, i32)) {
    let mut app = XApp::connect(display);
    let main = app.map((60, 80, 400, 300), GREEN, false);
    placed(session, APP);
    wait_focused(session, APP);
    let mut at = (0, 0);
    session.wait_for("the X server has the window where the tree has it", |session| {
        at = app.position(main);
        window_of(session, APP).is_some_and(|drawn| (drawn.x as i32, drawn.y as i32) == at)
    });
    (app, main, at)
}

/// gnoblin #785: an X11 menu that hangs past its window is drawn, over the window and past it, and takes the pointer and the
/// press where it hangs past it. It takes no focus and is no window to the plugins, and it goes when it is unmapped. The menu was
/// never drawn, and the pointer reached it only over its window, where Xwayland finds it in the X stacking.
#[test]
fn an_x11_menu_is_drawn_past_its_window_and_takes_the_pointer_there() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (width, height) = screen_of(&session);
    let (mut app, main, (x, y)) = one_window(&display, &mut session);
    // The menu covers the window's bottom right corner and hangs 100 pixels right of it and 70 below it.
    let menu_at = (x + 300, y + 250);
    assert!(
        f64::from(menu_at.0 + 200) < width && f64::from(menu_at.1 + 120) < height,
        "the menu fits on the screen: the window is at {x}, {y} on {width} by {height}"
    );
    let past = (menu_at.0 + 150, menu_at.1 + 90);
    let over = (menu_at.0 + 40, menu_at.1 + 20);
    let colours = Colours::watch(&session, vec![past, over]);
    colours.wait(
        &mut session,
        "the window is drawn under where the menu goes",
        1,
        GREEN,
        true,
    );
    assert_ne!(colours.at(0), Some(RED), "nothing red is drawn before the menu maps");
    let windows_before = windows(&session);

    let menu = app.map((menu_at.0 as i16, menu_at.1 as i16, 200, 120), RED, true);
    colours.wait(&mut session, "the menu is drawn past its window", 0, RED, true);
    colours.wait(&mut session, "the menu is drawn over its window", 1, RED, true);
    assert_eq!(
        windows(&session),
        windows_before,
        "the plugins are given no window for the menu"
    );
    session.wait_for("the plugins see the menu as a popup of its window", has_popup);

    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    pointer.move_to(past.0 as u32, past.1 as u32);
    app.wait_heard("the pointer enter the menu past its window", menu, |heard| {
        heard == Heard::Enter
    });
    app.wait_heard("the pointer move over the menu past its window", menu, |heard| {
        heard.is_motion_to(150, 90)
    });
    pointer.click(BTN_LEFT);
    app.wait_heard("a press on the menu past its window", menu, |heard| {
        heard == Heard::Press
    });
    // Back over the window: an event the session sends after anything the press could have changed.
    pointer.move_to((x + 20) as u32, (y + 20) as u32);
    app.wait_heard("the pointer enter the window again", main, |heard| {
        heard == Heard::Enter
    });
    assert!(flag_of(&session.ipc(), APP, "focused"), "the window keeps the keyboard");
    assert_ne!(app.focus(), menu, "the menu is not given the X input focus");
    assert!(
        !app.has_heard(menu, |heard| heard == Heard::Focus),
        "the menu is told of no focus"
    );

    app.unmap(menu);
    colours.wait(
        &mut session,
        "the menu leaves the screen when it is unmapped",
        0,
        RED,
        false,
    );
    colours.wait(
        &mut session,
        "the window shows again where the menu was",
        1,
        GREEN,
        true,
    );
    session.wait_for("the menu's popup leaves the window's tree", |session| {
        !has_popup(session)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// gnoblin #785: an X11 tooltip that the client maps away from any window (an override-redirect window over the bare desktop) is
/// drawn and takes the pointer, takes no focus, and goes when it is unmapped.
#[test]
fn an_x11_tooltip_away_from_its_window_is_drawn_and_takes_the_pointer() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (width, height) = screen_of(&session);
    let (mut app, main, (x, y)) = one_window(&display, &mut session);
    // The tooltip goes in the corner of the screen farthest from the window.
    let (tip_w, tip_h) = (160, 40);
    let left = f64::from(x + 200) > width / 2.0;
    let top = f64::from(y + 150) > height / 2.0;
    let tip_at = (
        if left { 20 } else { width as i32 - tip_w - 20 },
        if top { 20 } else { height as i32 - tip_h - 20 },
    );
    let inside = |(px, py): (i32, i32)| px >= x && px < x + 400 && py >= y && py < y + 300;
    assert!(
        !inside(tip_at) && !inside((tip_at.0 + tip_w, tip_at.1 + tip_h)),
        "the tooltip is away from the window"
    );
    let centre = (tip_at.0 + tip_w / 2, tip_at.1 + tip_h / 2);
    let colours = Colours::watch(&session, vec![centre]);
    assert_ne!(
        colours.at(0),
        Some(BLUE),
        "nothing blue is drawn before the tooltip maps"
    );

    let tip = app.map(
        (tip_at.0 as i16, tip_at.1 as i16, tip_w as u16, tip_h as u16),
        BLUE,
        true,
    );
    colours.wait(&mut session, "the tooltip is drawn", 0, BLUE, true);

    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    pointer.move_to(centre.0 as u32, centre.1 as u32);
    app.wait_heard("the pointer enter the tooltip", tip, |heard| heard == Heard::Enter);
    app.wait_heard("the pointer move over the tooltip", tip, |heard| {
        heard.is_motion_to((tip_w / 2) as i16, (tip_h / 2) as i16)
    });
    pointer.move_to((x + 20) as u32, (y + 20) as u32);
    app.wait_heard("the pointer enter the window again", main, |heard| {
        heard == Heard::Enter
    });
    assert!(flag_of(&session.ipc(), APP, "focused"), "the window keeps the keyboard");
    assert!(
        !app.has_heard(tip, |heard| heard == Heard::Focus),
        "the tooltip is told of no focus"
    );

    app.unmap(tip);
    colours.wait(
        &mut session,
        "the tooltip leaves the screen when it is unmapped",
        0,
        BLUE,
        false,
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// gnoblin #785: X11 menus follow their client's moves, and keep the X server's stacking among themselves: a submenu mapped over
/// its menu is drawn over it, and the menu raised again is drawn over the submenu.
#[test]
fn x11_menus_follow_their_moves_and_keep_their_stacking() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (mut app, _main, (x, y)) = one_window(&display, &mut session);
    let menu_at = (x + 300, y + 100);
    // The submenu overlaps the menu's right half; the menu then moves 60 pixels down.
    let overlap = (menu_at.0 + 150, menu_at.1 + 20);
    let moved_only = (menu_at.0 + 20, menu_at.1 + 140);
    let left_behind = (menu_at.0 + 20, menu_at.1 + 20);
    let colours = Colours::watch(&session, vec![overlap, moved_only, left_behind]);

    let menu = app.map((menu_at.0 as i16, menu_at.1 as i16, 200, 120), RED, true);
    colours.wait(&mut session, "the menu is drawn", 0, RED, true);
    let submenu = app.map(((menu_at.0 + 100) as i16, menu_at.1 as i16, 200, 120), BLUE, true);
    colours.wait(&mut session, "the submenu is drawn over the menu", 0, BLUE, true);
    app.raise(menu);
    colours.wait(
        &mut session,
        "the menu raised again is drawn over the submenu",
        0,
        RED,
        true,
    );

    app.unmap(submenu);
    app.move_to(menu, menu_at.0, menu_at.1 + 60);
    colours.wait(&mut session, "the menu is drawn where it moved", 1, RED, true);
    colours.wait(&mut session, "the menu leaves where it was", 2, RED, false);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// gnoblin #785: an X11 menu is shown and hidden with the window it belongs to: on a workspace that is not shown it is not drawn,
/// and it is drawn again when its workspace is shown again.
#[test]
fn an_x11_menu_is_hidden_with_its_window_on_a_workspace_that_is_not_shown() {
    let Some((_prefix, mut session, display)) = x11_session_with(FOUR) else {
        return;
    };
    session.wait_log("the workspace switcher runs", |line| {
        line.contains("the plugin workspace-switcher runs from ")
    });
    let (mut app, _main, (x, y)) = one_window(&display, &mut session);
    let menu_at = (x + 300, y + 250);
    let past = (menu_at.0 + 150, menu_at.1 + 90);
    let colours = Colours::watch(&session, vec![past]);
    app.map((menu_at.0 as i16, menu_at.1 as i16, 200, 120), RED, true);
    colours.wait(&mut session, "the menu is drawn", 0, RED, true);

    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_2);
    colours.wait(&mut session, "the menu is hidden with its workspace", 0, RED, false);
    keys.super_plus(KEY_1);
    colours.wait(&mut session, "the menu is drawn again with its workspace", 0, RED, true);
    assert!(session.exited().is_none(), "{}", session.log_text());
}
