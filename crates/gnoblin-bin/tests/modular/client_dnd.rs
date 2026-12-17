//! Drag and drop between clients under the bundled plugins (gnoblin-03id): the shipped binary with every bundled plugin
//! running, two clients, and a real pointer and keyboard (`zwlr_virtual_pointer_v1`, `zwp_virtual_keyboard_v1`).
//!
//! What is asserted is what each client is told: the target `wl_data_device.enter` and `drop`, the source
//! `wl_data_source.dnd_drop_performed` or `cancelled`. Before the fix the compositor cancelled every drag as it started.
//! The X11 tests run the session's own Xwayland with an X11 client that speaks XDND (`xdnd.rs`); they are skipped, with
//! the reason printed, on a machine with no `Xwayland` on `PATH`.

use std::time::{Duration, Instant};

use crate::desktop_windows::{NO_PINGS, window_of};
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Home, Launch, Pointer, Prefix, Typist};
use crate::support::{DragLog, Mapper, Window};
use crate::xdnd::XWindow;

/// The evdev code of Escape.
const KEY_ESC: u32 = 1;

/// How long a window's rectangle holds before [`placed`] takes it as placed.
const PLACED_HOLDS: Duration = Duration::from_millis(300);
/// How long it holds at 0,0, where every new window is before the plugin places it.
const PLACED_AT_ORIGIN_HOLDS: Duration = Duration::from_millis(1500);

/// A session of the bundled plugins with every one of them running. The test clients are dispatched only when a test
/// asks them something, so the session does not ping them (an unanswered ping opens the alerts plugin's alert, which
/// takes the keyboard).
pub(super) fn bundled_session() -> (Prefix, Gnoblin) {
    bundled_session_with("")
}

/// [`bundled_session`], with `extra` appended to `config.kdl` (a plugin's block). A plugin with a block loads after the bundled
/// plugins that have none, so a caller waits for it to run.
pub(super) fn bundled_session_with(extra: &str) -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &format!("{NO_PINGS}{extra}"));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    (prefix, session)
}

/// The window of `app` once the plugin has placed it: a new window is in the tree at 0,0 before the plugin places it a
/// turn or more later, so the rectangle is read until it has held for [`PLACED_HOLDS`], or [`PLACED_AT_ORIGIN_HOLDS`]
/// at 0,0.
pub(super) fn placed(session: &mut Gnoblin, app: &str) -> Window {
    let mut held: Option<(Window, Instant)> = None;
    session.wait_for(&format!("{app} is placed at a rectangle that holds"), |session| {
        let Some(window) = window_of(session, app).filter(|window| window.width > 0.0) else {
            held = None;
            return false;
        };
        let since = match &held {
            Some((before, since)) if *before == window => *since,
            _ => Instant::now(),
        };
        let holds = if (window.x, window.y) == (0.0, 0.0) {
            PLACED_AT_ORIGIN_HOLDS
        } else {
            PLACED_HOLDS
        };
        held = Some((window, since));
        since.elapsed() >= holds
    });
    held.expect("the window was placed").0
}

/// A point of `window` that `other` does not cover, in whole logical pixels: the plugin cascades new windows, so the
/// two overlap, and a click raises the window it lands on.
fn only_in(window: &Window, other: &Window) -> (u32, u32) {
    let inside = |x: f64, y: f64, rect: &Window| {
        x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
    };
    let (left, top) = (window.x + 10.0, window.y + 10.0);
    let (right, bottom) = (window.x + window.width - 10.0, window.y + window.height - 10.0);
    [(left, top), (right, top), (left, bottom), (right, bottom)]
        .into_iter()
        .find(|&(x, y)| !inside(x, y, other))
        .map(|(x, y)| (x as u32, y as u32))
        .unwrap_or_else(|| panic!("{other:?} covers every corner of {window:?}"))
}

/// Two clients that take part in drag and drop, each with one window where the plugin put it; the pointer is pressed
/// in the first window, and the first client has started a drag with that press.
struct Drag {
    source: Mapper,
    target: Mapper,
    pointer: Pointer,
    target_point: (u32, u32),
}

impl Drag {
    fn start(session: &mut Gnoblin) -> Self {
        let (width, height) = screen_of(session);
        let mut source = Mapper::connect(&session.wayland());
        source.join_drag_and_drop();
        source.map_window_sized("drag-from", "from", 300, 200);
        let mut target = Mapper::connect(&session.wayland());
        target.join_drag_and_drop();
        target.map_window_sized("drop-on", "on", 300, 200);
        let from = placed(session, "drag-from");
        let on = placed(session, "drop-on");
        let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
        let at = only_in(&from, &on);
        pointer.move_to(at.0, at.1);
        pointer.button(BTN_LEFT, true);
        session.wait_for("the source client hears the press", |_| {
            source.roundtrip();
            source.press_serial().is_some()
        });
        source.start_drag(0);
        Self {
            source,
            target,
            pointer,
            target_point: only_in(&on, &from),
        }
    }

    /// Moves the pointer, still pressed, onto the part of the target's window the source's does not cover, in steps as
    /// a hand does.
    fn over_the_target(&mut self, session: &mut Gnoblin) {
        let (x, y) = self.target_point;
        for step in (0..4).rev() {
            self.pointer.move_to(x, y - step * 2);
        }
        let target = &mut self.target;
        session.wait_for("the drag enters the target's window", |_| target.drag().entered >= 1);
        // The target answered the enter (`accept`, `set_actions`) while dispatching it; one more round trip sends the
        // answer and waits until the session has read it, as a toolkit's answer reaches it long before the release.
        target.drag();
    }
}

/// A drag let go over another client's window is dropped there, and its source is told the drop was performed.
#[test]
fn a_client_drag_drops_on_another_clients_window() {
    let (_prefix, mut session) = bundled_session();
    let mut drag = Drag::start(&mut session);
    assert_eq!(drag.source.drag().cancelled, 0, "the drag was cancelled as it started");
    drag.over_the_target(&mut session);
    drag.pointer.button(BTN_LEFT, false);
    let (source, target) = (&mut drag.source, &mut drag.target);
    session.wait_for("the target is told of the drop", |_| target.drag().dropped == 1);
    session.wait_for("the source is told the drop was performed", |_| {
        source.drag().drop_performed == 1
    });
    assert_eq!(source.drag().cancelled, 0, "a performed drop was also cancelled");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A move the source asks for with the press it started the drag with (GTK 4 asks for both) moves nothing: the window
/// stays where it was and the drag still reaches the target. Before, the plugin moved the source's window along under
/// the drag point, so the drag was only ever over the source's own window.
#[test]
fn a_move_asked_with_a_drags_press_moves_nothing() {
    let (_prefix, mut session) = bundled_session();
    let mut drag = Drag::start(&mut session);
    let before = window_of(&session, "drag-from").expect("the source's window");
    drag.source.request_move(0);
    drag.over_the_target(&mut session);
    drag.pointer.button(BTN_LEFT, false);
    let (source, target) = (&mut drag.source, &mut drag.target);
    session.wait_for("the target is told of the drop", |_| target.drag().dropped == 1);
    session.wait_for("the source is told the drop was performed", |_| {
        source.drag().drop_performed == 1
    });
    let after = window_of(&session, "drag-from").expect("the source's window");
    assert_eq!(after, before, "the source's window moved during the drag");
}

/// Escape cancels a drag under way: the source is told `cancelled`, the surface under the drag `leave`, and nothing is
/// dropped when the button is let go afterwards.
#[test]
fn escape_cancels_a_client_drag() {
    let (_prefix, mut session) = bundled_session();
    let mut drag = Drag::start(&mut session);
    drag.over_the_target(&mut session);
    let mut keys = Typist::connect(&session.wayland());
    keys.tap(KEY_ESC);
    let (source, target) = (&mut drag.source, &mut drag.target);
    session.wait_for("the source is told the drag was cancelled", |_| {
        source.drag().cancelled == 1
    });
    session.wait_for("the target is told the drag left", |_| target.drag().left >= 1);
    drag.pointer.button(BTN_LEFT, false);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        drag.target.drag(),
        DragLog {
            entered: 1,
            left: 1,
            ..DragLog::default()
        },
        "a cancelled drag dropped"
    );
}

/// A drag let go over no client's window (the bare desktop) drops nowhere: its source is told `cancelled`.
#[test]
fn a_client_drag_let_go_over_nothing_is_cancelled() {
    let (_prefix, mut session) = bundled_session();
    let (width, height) = screen_of(&session);
    let mut drag = Drag::start(&mut session);
    assert_eq!(drag.source.drag().cancelled, 0, "the drag was cancelled as it started");
    // The bottom right corner, past both windows.
    drag.pointer.move_to(width as u32 - 5, height as u32 - 5);
    drag.pointer.button(BTN_LEFT, false);
    let source = &mut drag.source;
    session.wait_for("the source is told the drag was cancelled", |_| {
        source.drag().cancelled == 1
    });
    assert_eq!(drag.target.drag().dropped, 0, "the target was told of a drop");
}

/// A session of the bundled plugins with its X server, and the X display it serves (`:N`), read the way an application
/// of the session gets it: an autostart entry writes its `DISPLAY`. `None`, with the reason printed, when no `Xwayland`
/// is on `PATH`.
pub(super) fn x11_session() -> Option<(Prefix, Gnoblin, String)> {
    x11_session_with("")
}

/// [`x11_session`], with `extra` appended to `config.kdl` (a plugin's block).
pub(super) fn x11_session_with(extra: &str) -> Option<(Prefix, Gnoblin, String)> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    if !std::env::split_paths(&path).any(|dir| dir.join("Xwayland").is_file()) {
        eprintln!("skipped: no Xwayland on PATH, so the session has no X11");
        return None;
    }
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let marker = home.root().join("display");
    let part = home.root().join("display.part");
    home.write(
        "config/gnoblin/config.kdl",
        &format!(
            "{NO_PINGS}autostart {{\n    probe {{\n        command \"/bin/sh\" \"-c\" \"printf %s \\\"${{DISPLAY-}}\\\" > '{}' && mv '{}' '{}'\"\n    }}\n}}\n{extra}",
            part.display(),
            part.display(),
            marker.display()
        ),
    );
    let launch = Launch::guardian(&[])
        .with_binary(prefix.binary())
        .with_env("PATH", &path);
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    session.wait_for("the session's DISPLAY is written", |_| marker.exists());
    let display = std::fs::read_to_string(&marker).expect("the session's DISPLAY");
    assert!(
        display.starts_with(':'),
        "the session has no X server: DISPLAY {display:?}: {}",
        session.log_text()
    );
    Some((prefix, session, display))
}

/// The point `step` of `steps` on the way from `from` to `to`.
fn between(from: (u32, u32), to: (u32, u32), step: u32, steps: u32) -> (u32, u32) {
    let along =
        |a: u32, b: u32| (i64::from(a) + (i64::from(b) - i64::from(a)) * i64::from(step) / i64::from(steps)) as u32;
    (along(from.0, to.0), along(from.1, to.1))
}

/// A drag an X11 client starts (XDND, through the X11 window manager's proxy window) and lets go over a Wayland
/// client's window is dropped there.
#[test]
fn an_x11_drag_drops_on_a_wayland_window() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (width, height) = screen_of(&session);
    let mut source = XWindow::map(&display, "xdnd-from", (300, 200));
    let mut target = Mapper::connect(&session.wayland());
    target.join_drag_and_drop();
    target.map_window_sized("drop-on", "on", 300, 200);
    let from = placed(&mut session, "xdnd-from");
    let on = placed(&mut session, "drop-on");
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let (start, end) = (only_in(&from, &on), only_in(&on, &from));
    pointer.move_to(start.0, start.1);
    pointer.button(BTN_LEFT, true);
    source.wait_until("the press", |log| log.presses >= 1);
    source.start_drag();
    // The pointer goes over to the Wayland window in steps; the X11 client sends its XDND messages as each motion
    // reaches it, and the Wayland window is entered once the drag's types have reached the window manager.
    for step in 1..=8 {
        let (x, y) = between(start, end, step, 8);
        pointer.move_to(x, y);
        std::thread::sleep(Duration::from_millis(30));
        source.pump();
    }
    let mut nudge = 0;
    session.wait_for("the drag enters the Wayland window", |_| {
        nudge = 1 - nudge;
        pointer.move_to(end.0 + nudge, end.1);
        source.pump();
        target.drag().entered >= 1
    });
    // The target's answer to the enter (`accept`, `set_actions`) reaches the session before the release.
    target.drag();
    pointer.button(BTN_LEFT, false);
    session.wait_for("the Wayland window is told of the drop", |_| {
        source.pump();
        target.drag().dropped == 1
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A Wayland client's drag let go over an X11 window is dropped there: the window is spoken to in XDND (entered,
/// told where the pointer is, dropped on), converts the selection, and the Wayland source is told the drop was
/// performed.
#[test]
fn a_wayland_drag_drops_on_an_x11_window() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let (width, height) = screen_of(&session);
    let mut source = Mapper::connect(&session.wayland());
    source.join_drag_and_drop();
    source.map_window_sized("drag-from", "from", 300, 200);
    let mut target = XWindow::map(&display, "xdnd-on", (300, 200));
    target.accept_drops();
    let from = placed(&mut session, "drag-from");
    let on = placed(&mut session, "xdnd-on");
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let (start, end) = (only_in(&from, &on), only_in(&on, &from));
    pointer.move_to(start.0, start.1);
    pointer.button(BTN_LEFT, true);
    session.wait_for("the source client hears the press", |_| {
        source.roundtrip();
        source.press_serial().is_some()
    });
    source.start_drag(0);
    for step in 1..=4 {
        let (x, y) = between(start, end, step, 4);
        pointer.move_to(x, y);
    }
    session.wait_for("the X11 window is entered and told where the pointer is", |_| {
        target.pump();
        target.log.enters >= 1 && target.log.positions >= 1
    });
    // One more motion is answered after the window's first `XdndStatus` reached the window manager, so the drop is
    // let go over a target that has accepted.
    pointer.move_to(end.0 + 1, end.1);
    session.wait_for("the X11 window is told where the pointer is again", |_| {
        target.pump();
        target.log.positions >= 2
    });
    pointer.button(BTN_LEFT, false);
    session.wait_for("the X11 window is dropped on", |_| {
        target.pump();
        target.log.drops == 1
    });
    session.wait_for("the X11 window has the dropped data", |_| {
        target.pump();
        source.roundtrip();
        target.log.received.is_some()
    });
    session.wait_for("the Wayland source is told the drop was performed", |_| {
        target.pump();
        source.drag().drop_performed >= 1
    });
    let told = source.drag();
    assert_eq!(
        (told.drop_performed, told.cancelled),
        (1, 0),
        "the source is told the drop was performed once, and not cancelled"
    );
}
