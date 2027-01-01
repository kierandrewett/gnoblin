//! The pointer of a client that asks to move or resize its window (`xdg_toplevel.move`, `xdg_toplevel.resize`) in a real
//! session: the shipped binary with every bundled plugin running, a client that asks with the serial of a real button
//! press, and a virtual pointer (`zwlr_virtual_pointer_v1`) that then drags.
//!
//! The bundled `window-state` answers the request with a drag that follows the pointer. The press that asked is then the
//! drag's, not the client's: the client is told `wl_pointer.leave` before the pointer moves, hears nothing while the drag
//! lasts, and is told `enter` once the button is released over its window. A client that keeps the pointer through its own
//! move takes the drag's motion as its own (a toolkit's press on a titlebar button) and never learns the drag ended.
//!
//! The pointer stays visible for the whole drag. The session's cursor theme here draws each cursor as a solid square of its
//! own colour, and every frame is copied with the cursor drawn in it, so a test reads which cursor a person saw in each
//! frame: the theme's `grabbing` cursor while a move runs, the resize cursor of the edge the client named while a resize
//! runs, and the client's own cursor again once the release gives it the pointer back. A client that names its cursor
//! shape each time the pointer enters it (as toolkits do) is the client in every test, and a GTK 4 window, which draws
//! its own titlebar and asks for these drags itself, is dragged the same way when `gtk4-demo` is installed. A titlebar
//! the window frames draw and a Super drag keep a visible pointer too.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client_dnd::{bundled_session, placed};
use crate::desktop_windows::{NO_PINGS, titlebar_of, window_of};
use crate::screen_of;
use crate::support::frames::{FrameRecorder, Shot};
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Home, Launch, Pointer, Prefix, Typist};
use crate::support::{Mapper, PointerEvent, Window};

/// The client's window, which the request moves or resizes.
const APP: &str = "dragged";

/// How many steps the pointer takes on its way, as a hand drags.
const STEPS: u32 = 5;

/// A client with a window and the virtual pointer holding the left button down at `at`, a point of that window. The client
/// names the text cursor each time the pointer enters its window.
struct Pressed {
    client: Mapper,
    pointer: Pointer,
    before: Window,
    at: (f64, f64),
}

/// Maps a window and presses the left button at the point `inside` gives for it, once the client has been sent the press.
fn press(session: &mut Gnoblin, inside: impl FnOnce(&Window) -> (f64, f64)) -> Pressed {
    let (width, height) = screen_of(session);
    let mut client = Mapper::connect(&session.wayland());
    client.show_shape(Shape::Text);
    client.map_window_sized(APP, "Dragged", 400, 300);
    let before = placed(session, APP);
    let at = inside(&before);
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    pointer.move_to(at.0 as u32, at.1 as u32);
    pointer.button(BTN_LEFT, true);
    let log = client.pointer();
    session.wait_for("the client is sent the press", |_| {
        client.roundtrip();
        log.presses() > 0 && log.over()
    });
    Pressed {
        client,
        pointer,
        before,
        at,
    }
}

/// Moves the pointer from `from` by `by` in [`STEPS`] steps, the button still down.
fn drag(pointer: &mut Pointer, from: (f64, f64), by: (f64, f64)) {
    for step in 1..=STEPS {
        let share = f64::from(step) / f64::from(STEPS);
        pointer.move_to((from.0 + by.0 * share) as u32, (from.1 + by.1 * share) as u32);
    }
}

/// The client was told `leave` when it asked, before any motion of the drag, and nothing after it while the drag ran:
/// `heard` is what its pointer was told since the request.
fn assert_left_for_the_drag(heard: &[PointerEvent]) {
    assert_eq!(
        heard,
        [PointerEvent::Leave],
        "the client keeps the pointer through the drag its request started"
    );
}

/// Releases the button and waits for the client to be given the pointer back, then checks that `enter` is the first thing
/// it was told after the release: the release itself was the drag's.
fn release_and_assert_entered(session: &mut Gnoblin, pressed: &mut Pressed) {
    let log = pressed.client.pointer();
    let released = log.events().len();
    pressed.pointer.button(BTN_LEFT, false);
    let client = &mut pressed.client;
    session.wait_for("the client is given the pointer back after the release", |_| {
        client.roundtrip();
        log.over()
    });
    let heard = &log.events()[released..];
    assert_eq!(
        heard.first(),
        Some(&PointerEvent::Enter),
        "the first event after the release is enter: {heard:?}"
    );
}

/// A move request takes the pointer from the client for the drag and gives it back where the release leaves it.
#[test]
fn a_move_request_takes_the_pointer_until_the_release() {
    let (_prefix, mut session) = bundled_session();
    let mut pressed = press(&mut session, |window| (window.x + 40.0, window.y + 40.0));
    let log = pressed.client.pointer();
    let asked = log.events().len();
    pressed.client.request_move(0);
    let by = (100.0, 60.0);
    drag(&mut pressed.pointer, pressed.at, by);
    let wanted = (pressed.before.x + by.0, pressed.before.y + by.1);
    session.wait_for("the window follows the drag", |session| {
        window_of(session, APP)
            .is_some_and(|window| (window.x - wanted.0).abs() < 1.0 && (window.y - wanted.1).abs() < 1.0)
    });
    pressed.client.roundtrip();
    assert_left_for_the_drag(&log.events()[asked..]);
    release_and_assert_entered(&mut session, &mut pressed);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A resize request does the same. The press is near the bottom-right corner, which the drag then holds, and the pointer
/// drags inwards, so it is still over the client's surface at the release: the client is configured smaller and draws
/// nothing new.
#[test]
fn a_resize_request_takes_the_pointer_until_the_release() {
    let (_prefix, mut session) = bundled_session();
    let mut pressed = press(&mut session, |window| {
        (window.x + window.width - 8.0, window.y + window.height - 8.0)
    });
    let log = pressed.client.pointer();
    let asked = log.events().len();
    pressed.client.request_resize(0, ResizeEdge::BottomRight);
    let by = (-60.0, -40.0);
    drag(&mut pressed.pointer, pressed.at, by);
    let client = &mut pressed.client;
    session.wait_for("the client is configured at the size the drag left", |_| {
        client.roundtrip();
        client
            .configured(0)
            .is_some_and(|(width, height)| width <= 345 && width > 0 && height <= 265 && height > 0)
    });
    assert_left_for_the_drag(&log.events()[asked..]);
    release_and_assert_entered(&mut session, &mut pressed);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A resize request takes the side its client names wherever the press is. The press is 40 pixels inside the window's left
/// side and halfway down, where the press alone would take the left side, and the client names its right side: the client is
/// configured wider by the drag at its height, and its left side stays where it was.
#[test]
fn a_resize_request_resizes_from_the_edge_its_client_names_wherever_the_press_is() {
    let (_prefix, mut session) = bundled_session();
    let mut pressed = press(&mut session, |window| (window.x + 40.0, window.y + window.height / 2.0));
    pressed.client.request_resize(0, ResizeEdge::Right);
    let by = (60.0, 40.0);
    drag(&mut pressed.pointer, pressed.at, by);
    let client = &mut pressed.client;
    session.wait_for("the client is configured wider by the drag, at its height", |_| {
        client.roundtrip();
        client
            .configured(0)
            .is_some_and(|(width, height)| (459..=461).contains(&width) && (299..=301).contains(&height))
    });
    let after = window_of(&session, APP).expect("the window");
    assert!(
        (after.x - pressed.before.x).abs() < 1.0,
        "the left side stays: {after:?}, before {:?}",
        pressed.before
    );
    pressed.pointer.button(BTN_LEFT, false);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A session of the bundled plugins on `renderer`. `None`, with the reason printed, when the machine cannot create that renderer:
/// the compositor refuses to start then, as it must, and there is nothing to test.
fn session_on(renderer: &str) -> Option<(Prefix, Gnoblin)> {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write(
        "config/gnoblin/config.kdl",
        &format!("{NO_PINGS}compositor {{\n    renderer \"{renderer}\"\n}}\n"),
    );
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    let (ipc, wayland) = (session.ipc(), session.wayland());
    let deadline = Instant::now() + Duration::from_secs(60);
    while !(UnixStream::connect(&ipc).is_ok() && wayland.exists()) {
        if session.log_text().contains("the renderer could not be created") {
            eprintln!("skipping: the {renderer} renderer cannot be created on this machine");
            return None;
        }
        assert!(
            session.exited().is_none() && Instant::now() < deadline,
            "the compositor never served on {renderer}\n{}",
            session.log_text()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    Some((prefix, session))
}

/// gnoblin #999: a corner resize whose pointer goes to the top and left of the output goes as far as the pointer reaches: the
/// corner the drag holds follows it there and the opposite corner stays where it was. The press is 5 pixels inside the window's
/// top-left corner, so the window's corner ends 5 pixels beyond the edge the pointer reached.
fn corner_resize_to_the_output_corner(renderer: &str) {
    let Some((_prefix, mut session)) = session_on(renderer) else {
        return;
    };
    let mut pressed = press(&mut session, |window| (window.x + 5.0, window.y + 5.0));
    pressed.client.request_resize(0, ResizeEdge::TopLeft);
    let before = pressed.before.clone();
    let (right, bottom) = (before.x + before.width, before.y + before.height);
    // Up and left to the output's corner, the farthest the pointer goes.
    drag(&mut pressed.pointer, pressed.at, (-pressed.at.0, -pressed.at.1));
    let want = (before.x - 5.0, before.y - 5.0);
    let client = &mut pressed.client;
    session.wait_for("the window's corner is where the pointer reached", |session| {
        client.roundtrip();
        window_of(session, APP).is_some_and(|window| {
            (window.x - want.0).abs() < 1.0
                && (window.y - want.1).abs() < 1.0
                && (window.x + window.width - right).abs() < 1.0
                && (window.y + window.height - bottom).abs() < 1.0
        })
    });
    pressed.pointer.button(BTN_LEFT, false);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_corner_resize_dragged_to_the_output_corner_stops_where_the_pointer_does_on_software() {
    corner_resize_to_the_output_corner("software");
}

#[test]
fn a_corner_resize_dragged_to_the_output_corner_stops_where_the_pointer_does_on_gles() {
    corner_resize_to_the_output_corner("gles");
}

#[test]
fn a_corner_resize_dragged_to_the_output_corner_stops_where_the_pointer_does_on_vulkan() {
    corner_resize_to_the_output_corner("vulkan");
}

// ---- The pointer the drag shows ------------------------------------------------------------------------------------

/// The session's cursor theme: every cursor a test tells apart is a solid square of its own colour.
const THEME: &str = "drag-test";

/// The edge of each cursor's square, in pixels. Its hotspot is its top-left corner.
const CURSOR_EDGE: u32 = 24;

/// The theme's cursors and their colours, which no window here draws.
const CURSORS: [(&str, u32); 5] = [
    ("default", 0x10_e0_20),
    ("grabbing", 0xe0_10_d0),
    ("e-resize", 0x10_d0_e0),
    ("se-resize", 0xe0_d0_10),
    ("text", 0x20_40_f0),
];

/// Appends `value` to an Xcursor file, little-endian.
fn push(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

/// Writes the cursor `name` of [`THEME`] in `themes`: an Xcursor file of one opaque square of `colour`.
fn install_cursor(themes: &Path, name: &str, colour: u32) {
    const IMAGE: u32 = 0xfffd_0002;
    let directory = themes.join(THEME).join("cursors");
    std::fs::create_dir_all(&directory).expect("the theme's directory");
    let mut bytes = b"Xcur".to_vec();
    // The file header (its size, the version, one table entry) and the entry: an image of the nominal size at byte 28.
    for value in [16, 0x0001_0000, 1, IMAGE, CURSOR_EDGE, 28] {
        push(&mut bytes, value);
    }
    // The image's header (its size, type, nominal size, version), then its size, its hotspot and its delay.
    for value in [36, IMAGE, CURSOR_EDGE, 1, CURSOR_EDGE, CURSOR_EDGE, 0, 0, 0] {
        push(&mut bytes, value);
    }
    for _ in 0..CURSOR_EDGE * CURSOR_EDGE {
        push(&mut bytes, 0xff00_0000 | colour);
    }
    std::fs::write(directory.join(name), bytes).expect("the cursor file");
}

/// A session of every bundled plugin with [`THEME`] as its cursor theme, once the last bundled plugin runs.
fn themed_session() -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let themes = home.root().join("home/.icons");
    for (name, colour) in CURSORS {
        install_cursor(&themes, name, colour);
    }
    home.write(
        "config/gnoblin/config.kdl",
        &format!("{NO_PINGS}cursor {{\n    theme \"{THEME}\"\n}}\n"),
    );
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    (prefix, session)
}

/// What a frame draws of the pointer: the theme's cursor, by its index in [`CURSORS`], and the top-left corner of its square,
/// which is where the pointer is (the hotspot is that corner); `None` when it draws none of the theme's cursors.
type Drawn = Option<(usize, (i32, i32))>;

/// What `shot` draws of the pointer.
fn drawn_cursor(shot: &Shot<'_>, (width, height): (i32, i32)) -> Drawn {
    let mut counts = [0_u32; CURSORS.len()];
    let mut corners = [(i32::MAX, i32::MAX); CURSORS.len()];
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            if let Some(index) = shot
                .pixel(x, y)
                .and_then(|pixel| CURSORS.iter().position(|(_, colour)| *colour == pixel))
            {
                counts[index] += 1;
                corners[index] = (corners[index].0.min(x), corners[index].1.min(y));
            }
        }
    }
    // A whole square is 144 samples, and one the screen's edge cuts is fewer; a few stray pixels are never this many.
    let (index, count) = counts.iter().enumerate().max_by_key(|(_, count)| **count)?;
    if *count < 40 {
        return None;
    }
    // The samples are every other pixel, so the square starts at the first sample or the pixel before it.
    let colour = Some(CURSORS[index].1);
    let (x, y) = corners[index];
    let x = if shot.pixel(x - 1, y + 2) == colour { x - 1 } else { x };
    let y = if shot.pixel(x + 2, y - 1) == colour { y - 1 } else { y };
    Some((index, (x, y)))
}

/// The name of the theme's cursor a frame draws, or `none`.
fn name(drawn: Drawn) -> &'static str {
    drawn.map_or("none", |(index, _)| CURSORS[index].0)
}

/// Whether `drawn` has the pointer at `point`, to the pixel the rounding of a fractional position may move it.
fn at(drawn: Drawn, point: (i32, i32)) -> bool {
    drawn.is_some_and(|(_, (x, y))| (x - point.0).abs() <= 1 && (y - point.1).abs() <= 1)
}

/// Records what every frame copied draws of the pointer.
///
/// A copy is the frame drawn last when the compositor reads the request (`copy` into a shared-memory buffer does not wait
/// for damage), and the recorder asks for the next as soon as it has measured one; on a loaded machine one copy can take
/// longer than a whole drag. So a frame is placed in the drag by where it draws the pointer, not by when it was copied,
/// and a drag waits at each step until a frame with the pointer there has been copied ([`Cursors::wait_at`]).
struct Cursors {
    recorder: FrameRecorder<Drawn>,
    /// What the frame copied last draws.
    last: Arc<Mutex<Drawn>>,
}

impl Cursors {
    fn start(session: &Gnoblin) -> Self {
        let (width, height) = screen_of(session);
        let size = (width as i32, height as i32);
        let last = Arc::new(Mutex::new(None));
        let showing = Arc::clone(&last);
        let recorder = FrameRecorder::start_with_cursor(&session.wayland(), move |shot| {
            let drawn = drawn_cursor(shot, size);
            *showing.lock().unwrap_or_else(PoisonError::into_inner) = drawn;
            drawn
        });
        Self { recorder, last }
    }

    fn last(&self) -> Drawn {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the last frame copied draws the theme's cursor `name`.
    fn shows(&self, wanted: &str) -> bool {
        self.last().is_some() && name(self.last()) == wanted
    }

    /// Waits until a frame with the pointer at `point` has been copied: one drawn after the pointer got there.
    fn wait_at(&self, session: &mut Gnoblin, point: (i32, i32), what: &str) {
        session.wait_for(what, |_| at(self.last(), point));
    }

    /// Stops recording and checks the frames: every one draws a cursor and, when `drag` names a cursor and the points
    /// the pointer went through while the drag certainly held it, every frame with the pointer at one of them draws that
    /// cursor, and each of them has a frame.
    fn assert_drawn(self, drag: Option<(&str, &[(i32, i32)])>) {
        let frames = self.recorder.finish();
        let seen: Vec<String> = frames
            .iter()
            .map(|drawn| match drawn {
                Some((_, (x, y))) => format!("{}@{x},{y}", name(*drawn)),
                None => "none".to_owned(),
            })
            .collect();
        assert!(
            frames.iter().all(Option::is_some),
            "a frame draws no pointer (cursor@pointer of each frame): {seen:?}"
        );
        let Some((cursor, points)) = drag else {
            return;
        };
        for point in points {
            let during: Vec<&Drawn> = frames.iter().filter(|drawn| at(**drawn, *point)).collect();
            assert!(
                !during.is_empty(),
                "no frame has the pointer at {point:?} of the drag (cursor@pointer of each frame): {seen:?}"
            );
            assert!(
                during.iter().all(|drawn| name(**drawn) == cursor),
                "the drag does not draw {cursor} at {point:?} (cursor@pointer of each frame): {seen:?}"
            );
        }
    }
}

/// Waits until the frames draw the theme's cursor `name`, dispatching `client` meanwhile so it answers what it is told.
fn wait_drawn(session: &mut Gnoblin, cursors: &Cursors, client: &mut Mapper, name: &str, what: &str) {
    session.wait_for(what, |_| {
        client.roundtrip();
        cursors.shows(name)
    });
}

/// Drags `pointer` from `from` by `by` in [`STEPS`] steps, the button down, waiting after each until `followed` sees the
/// window follow that share of the way and a frame with the pointer there is copied. Answers the points of the steps
/// before the last: the drag holds the pointer at each, and the last is where the release leaves it.
fn drag_followed(
    session: &mut Gnoblin,
    cursors: &Cursors,
    pointer: &mut Pointer,
    from: (f64, f64),
    by: (f64, f64),
    mut followed: impl FnMut(&Gnoblin, f64) -> bool,
) -> Vec<(i32, i32)> {
    let mut points = Vec::new();
    for step in 1..=STEPS {
        let share = f64::from(step) / f64::from(STEPS);
        let point = ((from.0 + by.0 * share) as u32, (from.1 + by.1 * share) as u32);
        pointer.move_to(point.0, point.1);
        session.wait_for(&format!("the window follows step {step} of the drag"), |session| {
            followed(session, share)
        });
        let point = (point.0 as i32, point.1 as i32);
        cursors.wait_at(session, point, &format!("a frame of step {step} of the drag is copied"));
        points.push(point);
    }
    points.pop();
    points
}

/// A move request draws the theme's `grabbing` cursor in every frame of the drag, whatever cursor the client names
/// meanwhile, and the client's own cursor once the release gives it the pointer back.
#[test]
fn a_move_request_draws_the_grabbing_cursor_for_the_whole_drag() {
    let (_prefix, mut session) = themed_session();
    let mut pressed = press(&mut session, |window| (window.x + 40.0, window.y + 40.0));
    let cursors = Cursors::start(&session);
    wait_drawn(
        &mut session,
        &cursors,
        &mut pressed.client,
        "text",
        "the client's text cursor is drawn",
    );
    pressed.client.request_move(0);
    // The seat still takes a cursor from the client whose press started the drag; none it names is drawn until the release.
    pressed.client.name_shape(Shape::Text);
    let (before, by) = (pressed.before.clone(), (120.0, 80.0));
    let held = drag_followed(
        &mut session,
        &cursors,
        &mut pressed.pointer,
        pressed.at,
        by,
        |session, share| {
            window_of(session, APP).is_some_and(|window| {
                (window.x - (before.x + by.0 * share)).abs() < 1.0 && (window.y - (before.y + by.1 * share)).abs() < 1.0
            })
        },
    );
    release_and_assert_entered(&mut session, &mut pressed);
    wait_drawn(
        &mut session,
        &cursors,
        &mut pressed.client,
        "text",
        "the client's cursor is drawn after the release",
    );
    cursors.assert_drawn(Some(("grabbing", &held)));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A resize request from the bottom-right corner draws the theme's `se-resize` cursor in every frame of the drag, and the
/// client's own cursor once the release gives it the pointer back.
#[test]
fn a_resize_request_draws_the_resize_cursor_of_its_edge_for_the_whole_drag() {
    let (_prefix, mut session) = themed_session();
    let mut pressed = press(&mut session, |window| {
        (window.x + window.width - 8.0, window.y + window.height - 8.0)
    });
    let cursors = Cursors::start(&session);
    wait_drawn(
        &mut session,
        &cursors,
        &mut pressed.client,
        "text",
        "the client's text cursor is drawn",
    );
    pressed.client.request_resize(0, ResizeEdge::BottomRight);
    let (before, by) = (pressed.before.clone(), (-60.0, -40.0));
    let client = &mut pressed.client;
    let held = drag_followed(
        &mut session,
        &cursors,
        &mut pressed.pointer,
        pressed.at,
        by,
        |_, share| {
            client.roundtrip();
            client.configured(0).is_some_and(|(width, height)| {
                (f64::from(width) - (before.width + by.0 * share)).abs() <= 1.0
                    && (f64::from(height) - (before.height + by.1 * share)).abs() <= 1.0
            })
        },
    );
    release_and_assert_entered(&mut session, &mut pressed);
    wait_drawn(
        &mut session,
        &cursors,
        &mut pressed.client,
        "text",
        "the client's cursor is drawn after the release",
    );
    cursors.assert_drawn(Some(("se-resize", &held)));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A titlebar the window frames draw, dragged, and a window dragged with Super held both keep a pointer in every frame.
#[test]
fn a_framed_titlebar_drag_and_a_super_drag_keep_the_pointer_drawn() {
    let (_prefix, mut session) = themed_session();
    let (width, height) = screen_of(&session);
    let mut client = Mapper::connect(&session.wayland()).requesting_server_side();
    client.show_shape(Shape::Text);
    client.map_window_sized(APP, "Dragged", 400, 300);
    let before = placed(&mut session, APP);
    session.wait_for("the window frames draw its titlebar", |session| {
        titlebar_of(session, APP).is_some()
    });
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));

    // The titlebar: the frames' plugin drags the window.
    let at = titlebar_of(&session, APP).expect("the titlebar");
    pointer.move_to(at.0 as u32, at.1 as u32);
    let cursors = Cursors::start(&session);
    pointer.button(BTN_LEFT, true);
    let by = (100.0, 60.0);
    let _ = drag_followed(&mut session, &cursors, &mut pointer, at, by, |session, share| {
        window_of(session, APP).is_some_and(|window| {
            (window.x - (before.x + by.0 * share)).abs() < 1.0 && (window.y - (before.y + by.1 * share)).abs() < 1.0
        })
    });
    pointer.button(BTN_LEFT, false);
    let log = client.pointer();
    let inside = window_of(&session, APP).expect("the window");
    pointer.move_to((inside.x + 60.0) as u32, (inside.y + 60.0) as u32);
    session.wait_for("the client has the pointer after the titlebar drag", |_| {
        client.roundtrip();
        log.over()
    });
    wait_drawn(
        &mut session,
        &cursors,
        &mut client,
        "text",
        "the client's cursor is drawn after the titlebar drag",
    );
    cursors.assert_drawn(None);

    // Super held: the move binding drags the window from inside it.
    let before = window_of(&session, APP).expect("the window");
    let at = (before.x + 60.0, before.y + 60.0);
    pointer.move_to(at.0 as u32, at.1 as u32);
    let mut keys = Typist::connect(&session.wayland());
    let cursors = Cursors::start(&session);
    keys.hold_super();
    pointer.button(BTN_LEFT, true);
    let by = (-80.0, 40.0);
    let _ = drag_followed(&mut session, &cursors, &mut pointer, at, by, |session, share| {
        window_of(session, APP).is_some_and(|window| {
            (window.x - (before.x + by.0 * share)).abs() < 1.0 && (window.y - (before.y + by.1 * share)).abs() < 1.0
        })
    });
    pointer.button(BTN_LEFT, false);
    keys.release_super();
    wait_drawn(
        &mut session,
        &cursors,
        &mut client,
        "text",
        "the client's cursor is drawn after the Super drag",
    );
    cursors.assert_drawn(None);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The GTK 4 demo, started on the session with no other display.
pub(super) struct Gtk4Demo {
    child: Child,
    /// The client's own protocol log (`WAYLAND_DEBUG`), kept when it runs on the bus.
    protocol_log: Option<PathBuf>,
}

impl Gtk4Demo {
    /// The demo's app id.
    pub(super) const APP: &str = "gtk4-demo";
    /// Its app id on the session's message bus: its application id, which GTK names through `gtk_shell1` there.
    pub(super) const APP_ON_THE_BUS: &str = "org.gtk.Demo4";

    /// Whether `gtk4-demo` is installed; a test that needs it says it skips when it is not.
    pub(super) fn installed() -> bool {
        let found = Command::new("gtk4-demo").arg("--help").output().is_ok();
        if !found {
            eprintln!("skipping: gtk4-demo is not on PATH (install gtk-4-examples)");
        }
        found
    }

    /// Starts `gtk4-demo` on the session, or `None` when it is not installed. It has no message bus.
    pub(super) fn start(session: &Gnoblin) -> Option<Self> {
        Self::spawn(session, None)
    }

    /// [`Gtk4Demo::start`] on the session's message bus, as an app a person starts runs: there GTK also uses `gtk_shell1`,
    /// and hands its titlebar's clicks to the compositor (`gtk_surface1.titlebar_gesture`) instead of asking for the window
    /// menu itself. Its window has [`Gtk4Demo::APP_ON_THE_BUS`] as its app id.
    pub(super) fn start_on_the_bus(session: &Gnoblin) -> Option<Self> {
        Self::spawn(
            session,
            Some(session.bus_address().expect("a guardian session has a bus")),
        )
    }

    fn spawn(session: &Gnoblin, bus: Option<&str>) -> Option<Self> {
        let mut command = Command::new("gtk4-demo");
        for (key, value) in session.home().environment() {
            command.env(key, value);
        }
        let mut protocol_log = None;
        let stderr = match bus {
            Some(address) => {
                // On the bus the client logs its protocol traffic, so a test can check that it took the `gtk_shell1` path.
                let path = session.home().root().join("gtk4-demo-wayland.log");
                let file = std::fs::File::create(&path).ok()?;
                command
                    .env("DBUS_SESSION_BUS_ADDRESS", address)
                    .env("WAYLAND_DEBUG", "client");
                protocol_log = Some(path);
                Stdio::from(file)
            }
            None => {
                command.env_remove("DBUS_SESSION_BUS_ADDRESS");
                Stdio::null()
            }
        };
        // The system's data directories: GTK reads its schemas and icons there.
        let child = command
            .env("WAYLAND_DISPLAY", session.wayland())
            .env_remove("DISPLAY")
            .env("XDG_DATA_DIRS", "/usr/local/share:/usr/share")
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env("GTK_A11Y", "none")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .ok()?;
        Some(Self { child, protocol_log })
    }

    /// Checks, from the client's own protocol log, that it took the `gtk_shell1` path a test on the bus is about: it bound
    /// `gtk_shell1` at version 2 or later, made a `gtk_surface1` for its window, and was told its resizable edges
    /// (`configure_edges`) before the first configure that came after. A session that served no `gtk_shell1` fails here, not
    /// with a pass that never touched it.
    pub(super) fn assert_uses_gtk_shell(&self) {
        let path = self.protocol_log.as_ref().expect("gtk4-demo runs on the bus");
        let log = std::fs::read_to_string(path).expect("the client's protocol log");
        let lines: Vec<&str> = log.lines().collect();
        // `-> wl_registry#2.bind(60, "gtk_shell1", 6, new id [unknown]#26)`: the third argument is the version bound.
        let version = lines.iter().find_map(|line| {
            let (_, args) = line.split_once(".bind(")?;
            let mut args = args.split(", ");
            (args.nth(1)? == "\"gtk_shell1\"")
                .then(|| args.next()?.parse::<u32>().ok())
                .flatten()
        });
        assert!(
            version.is_some_and(|version| version >= 2),
            "gtk4-demo binds gtk_shell1 at version 2 or later: {version:?}"
        );
        // `-> gtk_shell1#26.get_gtk_surface(new id gtk_surface1#48, wl_surface#43)`
        let (made, surface) = lines
            .iter()
            .enumerate()
            .find_map(|(at, line)| {
                let (_, rest) = line.split_once(".get_gtk_surface(new id ")?;
                Some((at, rest.split(',').next()?.to_owned()))
            })
            .expect("gtk4-demo makes a gtk_surface1 for its window");
        let after = |what: &dyn Fn(&str) -> bool| lines.iter().skip(made).position(|line| what(line));
        let edges = after(&|line| line.contains(&format!("{surface}.configure_edges(")));
        let configure = after(&|line| line.contains("xdg_toplevel#") && line.contains(".configure("));
        assert!(
            matches!((edges, configure), (Some(edges), Some(configure)) if edges < configure),
            "{surface} is told its edges before the first configure after it was made: edges at {edges:?}, configure at {configure:?}"
        );
    }
}

impl Drop for Gtk4Demo {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// GTK 4 draws its own titlebar and resize borders and asks for the move and the resize itself, with the cursor shapes it
/// names: a drag of its header bar draws `grabbing` in every frame, and a drag of its right border draws `e-resize`. It runs on
/// the session's bus, as an app a person starts does: there GTK uses `gtk_shell1` and draws a resize border only on the edges
/// the compositor tells it are resizable (`gtk_surface1.configure_edges`). Told none, it drew no border and named no resize
/// cursor, so the right border showed the default cursor and could not be dragged.
#[test]
fn a_gtk4_window_dragged_by_its_header_bar_and_its_border_keeps_the_pointer_drawn() {
    if !Gtk4Demo::installed() {
        return;
    }
    let (_prefix, mut session) = themed_session();
    let demo = Gtk4Demo::start_on_the_bus(&session).expect("gtk4-demo starts");
    placed(&mut session, Gtk4Demo::APP_ON_THE_BUS);
    demo.assert_uses_gtk_shell();
    drag_by_the_header_bar_and_the_border(&mut session, demo, Gtk4Demo::APP_ON_THE_BUS);
}

/// With no bus, GTK 4 uses no `gtk_shell1` surface and takes every edge of a floating window as resizable: the same drags
/// draw the same cursors.
#[test]
fn a_gtk4_window_with_no_bus_dragged_by_its_header_bar_and_its_border_keeps_the_pointer_drawn() {
    if !Gtk4Demo::installed() {
        return;
    }
    let (_prefix, mut session) = themed_session();
    let demo = Gtk4Demo::start(&session).expect("gtk4-demo starts");
    drag_by_the_header_bar_and_the_border(&mut session, demo, Gtk4Demo::APP);
}

/// gnoblin #787: the right border GTK 4 keeps outside its window geometry takes a pointer that comes from outside the window, not
/// only one that moves out from inside it: GTK names the `e-resize` cursor there, and a drag from it narrows the window.
#[test]
fn a_gtk4_window_border_reached_from_outside_the_window_resizes_it() {
    if !Gtk4Demo::installed() {
        return;
    }
    let (_prefix, mut session) = themed_session();
    let demo = Gtk4Demo::start_on_the_bus(&session).expect("gtk4-demo starts");
    let app = Gtk4Demo::APP_ON_THE_BUS;
    let before = placed(&mut session, app);
    demo.assert_uses_gtk_shell();
    let (width, height) = screen_of(&session);
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    // The border, 3 pixels outside the window's right edge, reached from 40 pixels further out, where nothing of the window is.
    let at = (before.x + before.width + 3.0, before.y + before.height / 2.0);
    let cursors = Cursors::start(&session);
    pointer.move_to(at.0 as u32 + 40, at.1 as u32);
    cursors.wait_at(
        &mut session,
        (at.0 as i32 + 40, at.1 as i32),
        "a frame with the pointer outside the window is copied",
    );
    pointer.move_to(at.0 as u32, at.1 as u32);
    session.wait_for("GTK names the right border's resize cursor", |_| {
        cursors.shows("e-resize")
    });
    pointer.button(BTN_LEFT, true);
    let by = -90.0;
    for step in 1..=STEPS {
        let share = f64::from(step) / f64::from(STEPS);
        pointer.move_to((at.0 + by * share) as u32, at.1 as u32);
        session.wait_for(
            &format!("step {step} of the border drag narrows the window"),
            |session| {
                window_of(session, app).is_some_and(|window| (window.width - (before.width + by * share)).abs() <= 1.0)
            },
        );
    }
    pointer.button(BTN_LEFT, false);
    let after = window_of(&session, app).expect("the window");
    assert!(
        (after.x - before.x).abs() <= 1.0,
        "the left edge stays where it was: {before:?} to {after:?}"
    );
    drop(demo);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Drags the window of `app`, which `_demo` shows, by its header bar and then by its right border, and checks every frame of
/// each drag draws the drag's cursor.
fn drag_by_the_header_bar_and_the_border(session: &mut Gnoblin, _demo: Gtk4Demo, app: &str) {
    let (width, height) = screen_of(session);
    let before = placed(session, app);
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));

    // The header bar: GTK asks for the move once the pointer has left its drag threshold.
    let at = (before.x + before.width / 2.0, before.y + 20.0);
    pointer.move_to(at.0 as u32 - 30, at.1 as u32);
    pointer.move_to(at.0 as u32, at.1 as u32);
    let cursors = Cursors::start(session);
    pointer.button(BTN_LEFT, true);
    let by = (120.0, 80.0);
    // The points the move certainly held the pointer at: after the step that started it, and before the last.
    let mut held = Vec::new();
    let mut moving = false;
    for step in 1..=STEPS * 4 {
        let share = f64::from(step) / f64::from(STEPS * 4);
        let point = ((at.0 + by.0 * share) as u32, (at.1 + by.1 * share) as u32);
        pointer.move_to(point.0, point.1);
        session.wait_for(&format!("step {step} of the header bar drag is seen"), |session| {
            window_of(session, app).is_some_and(|window| {
                let moved = (window.x - before.x, window.y - before.y);
                // GTK asks once its threshold is passed: from then the window keeps up with the pointer.
                moved == (0.0, 0.0) || ((moved.0 - by.0 * share).abs() <= 1.0 && (moved.1 - by.1 * share).abs() <= 1.0)
            })
        });
        let point = (point.0 as i32, point.1 as i32);
        cursors.wait_at(
            session,
            point,
            &format!("a frame of step {step} of the header bar drag is copied"),
        );
        if moving && step < STEPS * 4 {
            held.push(point);
        }
        moving = window_of(session, app).is_some_and(|window| window.x != before.x);
    }
    pointer.button(BTN_LEFT, false);
    let moved = window_of(session, app).expect("the window");
    assert!(
        (moved.x - (before.x + by.0)).abs() <= 1.0 && (moved.y - (before.y + by.1)).abs() <= 1.0,
        "the header bar drag moved the window by {by:?}: {before:?} to {moved:?}"
    );
    cursors.assert_drawn(Some(("grabbing", &held)));

    // The right border, in the margin outside the window that GTK keeps for its resize borders, reached from inside.
    let at = (moved.x + moved.width + 3.0, moved.y + moved.height / 2.0);
    let cursors = Cursors::start(session);
    pointer.move_to(at.0 as u32 - 30, at.1 as u32);
    pointer.move_to(at.0 as u32, at.1 as u32);
    session.wait_for("GTK names the right border's resize cursor", |_| {
        cursors.shows("e-resize")
    });
    pointer.button(BTN_LEFT, true);
    let by = -90.0;
    let mut held = Vec::new();
    for step in 1..=STEPS {
        let share = f64::from(step) / f64::from(STEPS);
        let point = ((at.0 + by * share) as u32, at.1 as u32);
        pointer.move_to(point.0, point.1);
        session.wait_for(
            &format!("step {step} of the border drag narrows the window"),
            |session| {
                window_of(session, app).is_some_and(|window| (window.width - (moved.width + by * share)).abs() <= 1.0)
            },
        );
        let point = (point.0 as i32, point.1 as i32);
        cursors.wait_at(
            session,
            point,
            &format!("a frame of step {step} of the border drag is copied"),
        );
        // GTK asked for the resize as the press went down; the first step is the drag's, as every one before the last.
        if step < STEPS {
            held.push(point);
        }
    }
    pointer.button(BTN_LEFT, false);
    cursors.assert_drawn(Some(("e-resize", &held)));
    assert!(session.exited().is_none(), "{}", session.log_text());
}
