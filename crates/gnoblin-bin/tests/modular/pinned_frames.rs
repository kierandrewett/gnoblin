//! A frame's nodes follow their window's size in every frame the compositor draws, and a window's new size waits, for a short time,
//! for the pictures of the nodes painted for it.
//!
//! A frame plugin draws a bar above its window. The window's size is written by the layout, the client draws it a frame or more
//! later, and the plugin learns of it from the batch that follows. A bar that the plugin sizes trails the window by those frames;
//! a bar that is pinned to the window's edges (`pin`) is placed by the compositor from the size the window shows, in the frame that
//! shows it. [`FrameRecorder`] copies every frame the session draws, so each test finds the bar's two ends and the content's two
//! ends in the same frame, on the software, GLES and Vulkan renderers (a renderer the machine cannot create is skipped).
//!
//! # Failure modes
//!
//! 1. **A bar is wider or narrower than its window in a frame of a resize.** The plugin's width arrived a frame or two after the
//!    content's. Covered by `the_bundled_titlebar_is_as_wide_as_its_window_in_every_frame_of_a_maximise_on_*` and
//!    `a_pinned_bar_painted_for_the_window_is_as_wide_as_it_in_every_frame_of_a_maximise_on_*`.
//! 2. **A plugin that never paints the picture of a new size holds its window for good.** The size waits at most 50 ms and the
//!    window then shows it with the picture it has; the compositor logs that it did. Covered by
//!    `a_window_shows_its_new_size_when_the_plugin_paints_no_picture_for_it_in_time` and, for an X11 window (its frame is held the
//!    same way), `an_x11_window_shows_its_new_size_when_the_plugin_paints_no_picture_for_it_in_time`.

use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, Window as XWindowId, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::support::flag_of;
use crate::support::frames::{CellClient, FrameRecorder};
use crate::support::native_plugin::{Gnoblin, Home, Launch, Pointer, Prefix, Typist, bindings_of, std_plugins};

use super::bundled_plugins::FOUR;
use super::client_dnd::{placed, x11_session_with};
use super::desktop_windows::{NO_PINGS, SCREEN, rect_of};

/// The evdev codes of the keys and the button the tests press.
const KEY_UP: u32 = 103;
const BUTTON_LEFT: u32 = 0x110;

/// The keys that maximise a window.
const KEYS: &str = "shortcuts {\n    maximise binding=\"Super+Up\" call=\"window-state::maximise\"\n}\n";

/// The maximise motion, which draws the window at sizes in between. A machine that draws few of its frames, or copies few, is
/// given the motion again (see [`maximise_recorded`]).
const MOTION: &str = "window-state {\n    maximize-motion true\n    maximize-duration 1200\n}\n";

/// The character cell and the colour of the test window, as the compositor copies it (without its alpha).
const CELL: (i32, i32) = (6, 13);
const GREEN: u32 = 0x0020_a060;

/// The fills of the titlebar `window-frames` draws, with the keyboard and without (`plugins/window-frames/src/lib.rs`).
const FRAMES_BARS: [u32; 2] = [0x0041_4559, 0x0023_2634];

/// The bar the `pinned` fixture draws (`plugin-pinned`), and its height.
const FIXTURE_BAR: [u32; 1] = [0x00ff_00ff];
const FIXTURE_BAR_HEIGHT: f64 = 24.0;

/// What the compositor logs when a window's new size was shown before a plugin painted a picture of it.
const EXPIRED: &str = "painted no picture of the window's new size in time";

/// Where the bar and the content were in one copied frame, as the columns they cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    bar: Option<(i32, i32)>,
    content: Option<(i32, i32)>,
}

/// What a session needs of the bar's maker: the bundled `window-frames`, or the `pinned` fixture that paints, or one that does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frames {
    Bundled,
    Pinned { paints: bool },
}

/// The blocks of `config.kdl` for `frames`, on `renderer`.
fn config(renderer: &str, frames: Frames) -> String {
    let maker = match frames {
        Frames::Bundled => String::new(),
        Frames::Pinned { paints } => format!(
            "window-frames false\npinned {{\n    path \"{}\"\n    paints {paints}\n}}\n",
            std_plugins().pinned.display()
        ),
    };
    format!("{NO_PINGS}{FOUR}compositor {{\n    renderer \"{renderer}\"\n}}\n{KEYS}{MOTION}{maker}")
}

/// Starts a session of the bundled plugins on `renderer` with `frames` drawing the bars, and waits until it runs them. `None`, with
/// the reason printed, when the machine cannot create the renderer: the compositor refuses to start, as it must, and there is
/// nothing to test.
fn start(renderer: &str, frames: Frames) -> Option<(Prefix, Gnoblin)> {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &config(renderer, frames));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    let (ipc, wayland) = (session.ipc(), session.wayland());
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if UnixStream::connect(&ipc).is_ok() && wayland.exists() {
            break;
        }
        let log = session.log_text();
        if log.contains("the renderer could not be created") {
            eprintln!("skipping: the {renderer} renderer cannot be created on this machine");
            return None;
        }
        assert!(
            session.exited().is_none() && Instant::now() < deadline,
            "the compositor never served on {renderer}\n{log}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    if matches!(frames, Frames::Pinned { .. }) {
        session.wait_log("the fixture made its bars", |line| line.contains("pinned: bars ready"));
    }
    session.wait_chords_held(&bindings_of(KEYS));
    Some((prefix, session))
}

/// Waits until the window of `app` is maximised (or, with `maximised` false, is not) and its rectangle has held for 400 ms; returns
/// the rectangle.
#[track_caller]
fn wait_settled(session: &mut Gnoblin, app: &str, maximised: bool) -> (f64, f64, f64, f64) {
    let state = if maximised { "maximised" } else { "restored" };
    let mut held: Option<((f64, f64, f64, f64), Instant)> = None;
    session.wait_for(&format!("{app} is {state} and holds"), |session| {
        let Some(rect) = rect_of(session, app).filter(|rect| rect.2 > 0.0) else {
            held = None;
            return false;
        };
        let settled = flag_of(&session.ipc(), app, "maximised") == maximised;
        let since = match held {
            Some((before, since)) if before == rect && settled => since,
            _ => Instant::now(),
        };
        held = Some((rect, since));
        // A snapshot is work for the compositor: read it a few times a second.
        std::thread::sleep(Duration::from_millis(50));
        settled && since.elapsed() >= Duration::from_millis(400)
    });
    held.expect("a rectangle").0
}

/// How long [`maximise_recorded`] goes on maximising the window in search of frames of the motion.
const MOTION_DEADLINE: Duration = Duration::from_secs(120);

/// Maps the test window, focuses it with a click, copies every frame while a key maximises it, and returns the frames and the
/// rectangle the window ends on. The tree holds the area under a bar of `bar_height` from the key press: the compositor draws the
/// window's presented rectangle through the sizes in between, and a bar pinned to the window is placed from that rectangle.
///
/// A busy machine copies few frames of the motion, so this restores the window and maximises it again, each run with a recorder
/// of its own, until the frames copied so far hold a resize ([`holds_a_resize`]) or [`MOTION_DEADLINE`] passes. It returns every
/// copied frame of every run, and the window ends maximised.
fn maximise_recorded(session: &mut Gnoblin, bar: &'static [u32], bar_height: f64) -> (Vec<Seen>, (f64, f64, f64, f64)) {
    let _cells = CellClient::map(&session.wayland(), "pinned", CELL, (420, 260), 0xff00_0000 | GREEN);
    let window = placed(session, "pinned");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(
        (window.x + window.width / 2.0) as u32,
        (window.y + window.height / 2.0) as u32,
    );
    pointer.click(BUTTON_LEFT);
    let mut keys = Typist::connect(&session.wayland());
    let area = (0.0, bar_height, f64::from(SCREEN.0), f64::from(SCREEN.1) - bar_height);
    let started = Instant::now();
    let mut frames = Vec::new();
    loop {
        let recorder = FrameRecorder::start(&session.wayland(), move |shot| Seen {
            bar: shot.columns_of(bar),
            content: shot.columns_of(&[GREEN]),
        });
        keys.super_plus(KEY_UP);
        let mut end = wait_settled(session, "pinned", true);
        if end != area {
            // The window is flagged maximised, and a machine so busy that the client has not answered the configure yet holds it
            // at its old size: wait for the area.
            session.wait_for(
                &format!("the maximised window reaches {area:?} from {end:?}"),
                |session| rect_of(session, "pinned") == Some(area),
            );
            end = area;
        }
        // Frames of the settled window: a slow runner copies few, and may not have drawn the motion when the tree has settled.
        std::thread::sleep(Duration::from_millis(1500));
        frames.extend(recorder.finish());
        if holds_a_resize(&frames) || started.elapsed() >= MOTION_DEADLINE {
            return (frames, end);
        }
        // Restore the window, and let the motion that draws it end, so the next recorder starts from a window at rest.
        keys.super_plus(KEY_UP);
        wait_settled(session, "pinned", false);
        std::thread::sleep(Duration::from_millis(1500));
    }
}

/// Whether a bar spanning `bar` covers the columns of `content` in a frame. A frame at a size the window rests at (`exact`) shows the
/// two ends the same. While the compositor draws the window stretched between two sizes, a column at either edge of its picture is
/// blended with what is behind it, so the colour the test looks for starts and ends a column in; the bar, a solid fill, covers whole
/// pixels and so is not narrower than the window, and may be a pixel wider on each side.
fn covers(bar: (i32, i32), content: (i32, i32), exact: bool) -> bool {
    if exact {
        bar == content
    } else {
        bar.0 <= content.0 && content.0 <= bar.0 + 1 && bar.1 - 1 <= content.1 && content.1 <= bar.1
    }
}

/// The widths of the content, smallest first, in the frames that show both the bar and the content.
fn widths_shown(frames: &[Seen]) -> Vec<i32> {
    let mut widths: Vec<i32> = frames
        .iter()
        .filter(|seen| seen.bar.is_some())
        .filter_map(|seen| seen.content.map(|(left, right)| right - left))
        .collect();
    widths.sort_unstable();
    widths.dedup();
    widths
}

/// Whether the frames that show the bar and the content show the window at three widths or more: the one it started at, one on
/// the way and the one it ended at. With fewer, no copied frame belongs to the resize, so there is no bar to compare with its window.
fn holds_a_resize(frames: &[Seen]) -> bool {
    widths_shown(frames).len() >= 3
}

/// Asserts that the bar covers the columns the content covers in every frame that shows both, and that the frames hold a resize
/// of the window ([`holds_a_resize`]).
#[track_caller]
fn assert_bar_follows_content(frames: &[Seen], what: &str) {
    let widths = widths_shown(frames);
    assert!(
        holds_a_resize(frames),
        "{what}: the frames show the window at only {} widths, and a resize takes at least three (its first, one in between \
         and its last): {widths:?} in {frames:?}",
        widths.len()
    );
    // The window rests at the narrowest width seen and ends on the screen's: every other width is a frame of the motion.
    let rests = |width: i32| width == widths[0] || i32::try_from(SCREEN.0).is_ok_and(|end| width == end);
    let off: Vec<(usize, &Seen)> = frames
        .iter()
        .enumerate()
        .filter(|(_, seen)| {
            matches!((seen.bar, seen.content),
                (Some(bar), Some(content)) if !covers(bar, content, rests(content.1 - content.0)))
        })
        .collect();
    assert!(
        off.is_empty(),
        "{what}: the bar and the content differ in {} of {} frames (widths seen {widths:?}): {off:?}",
        off.len(),
        frames.len()
    );
}

fn bundled_titlebar_follows_a_maximise(renderer: &str) {
    let Some((_prefix, mut session)) = start(renderer, Frames::Bundled) else {
        return;
    };
    let (frames, end) = maximise_recorded(&mut session, &FRAMES_BARS, 28.0);
    eprintln!("{renderer}: {} frames copied, the window ends at {end:?}", frames.len());
    assert_bar_follows_content(&frames, &format!("window-frames on {renderer}"));
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_bundled_titlebar_is_as_wide_as_its_window_in_every_frame_of_a_maximise_on_software() {
    bundled_titlebar_follows_a_maximise("software");
}

#[test]
fn the_bundled_titlebar_is_as_wide_as_its_window_in_every_frame_of_a_maximise_on_gles() {
    bundled_titlebar_follows_a_maximise("gles");
}

#[test]
fn the_bundled_titlebar_is_as_wide_as_its_window_in_every_frame_of_a_maximise_on_vulkan() {
    bundled_titlebar_follows_a_maximise("vulkan");
}

fn pinned_bar_follows_a_maximise(renderer: &str) {
    let Some((_prefix, mut session)) = start(renderer, Frames::Pinned { paints: true }) else {
        return;
    };
    let (frames, end) = maximise_recorded(&mut session, &FIXTURE_BAR, FIXTURE_BAR_HEIGHT);
    eprintln!("{renderer}: {} frames copied, the window ends at {end:?}", frames.len());
    assert_bar_follows_content(&frames, &format!("the pinned bar on {renderer}"));
    assert_eq!(
        end,
        (
            0.0,
            FIXTURE_BAR_HEIGHT,
            f64::from(SCREEN.0),
            f64::from(SCREEN.1) - FIXTURE_BAR_HEIGHT
        ),
        "the window fills the area under its bar\n{}",
        session.log_text()
    );
    // The wait is bounded by 50 ms, which a renderer that draws a frame in more than that (software, on a busy machine) can pass
    // before the plugin's picture of a size reaches the compositor: such a size is then shown with the picture there is, and the bar,
    // being pinned, is as wide as the window all the same. How often a wait runs out is the speed of the machine, so it is not asserted.
    let log = session.log_text();
    assert!(session.exited().is_none(), "{log}");
}

#[test]
fn a_pinned_bar_painted_for_the_window_is_as_wide_as_it_in_every_frame_of_a_maximise_on_software() {
    pinned_bar_follows_a_maximise("software");
}

#[test]
fn a_pinned_bar_painted_for_the_window_is_as_wide_as_it_in_every_frame_of_a_maximise_on_gles() {
    pinned_bar_follows_a_maximise("gles");
}

#[test]
fn a_pinned_bar_painted_for_the_window_is_as_wide_as_it_in_every_frame_of_a_maximise_on_vulkan() {
    pinned_bar_follows_a_maximise("vulkan");
}

/// The lines of the log that say a size was shown before its picture came.
fn expiries(session: &Gnoblin) -> Vec<String> {
    session
        .log()
        .into_iter()
        .map(|line| line.text)
        .filter(|text| text.contains(EXPIRED))
        .collect()
}

#[test]
fn a_window_shows_its_new_size_when_the_plugin_paints_no_picture_for_it_in_time() {
    // The fixture paints the bar once, for the width the window is mapped at, and never again. The maximise's sizes each wait 50 ms
    // for a picture, and the window then shows them: it still reaches the area, the bar (pinned) is as wide as it in every frame, and
    // the compositor says it showed a size without the picture.
    let Some((_prefix, mut session)) = start("software", Frames::Pinned { paints: false }) else {
        return;
    };
    let (frames, end) = maximise_recorded(&mut session, &FIXTURE_BAR, FIXTURE_BAR_HEIGHT);
    assert_eq!(
        end,
        (
            0.0,
            FIXTURE_BAR_HEIGHT,
            f64::from(SCREEN.0),
            f64::from(SCREEN.1) - FIXTURE_BAR_HEIGHT
        ),
        "the window reaches its maximised rectangle although no picture of it was painted"
    );
    assert_bar_follows_content(&frames, "the pinned bar with no pictures");
    let lines = expiries(&session);
    assert!(
        !lines.is_empty(),
        "the compositor logged that it waited out the pictures: {}",
        session.log_text()
    );
    assert!(
        lines.iter().any(|line| line.contains("1024")),
        "a line names the maximised width: {lines:?}"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// An X11 window with no size hints, mapped at the origin.
struct X11Window {
    connection: RustConnection,
    window: XWindowId,
}

impl X11Window {
    fn map(display: &str, name: &str, size: (u16, u16)) -> Self {
        let deadline = Instant::now() + Duration::from_secs(10);
        let (connection, screen) = loop {
            match RustConnection::connect(Some(display)) {
                Ok(connected) => break connected,
                Err(error) => {
                    assert!(Instant::now() < deadline, "no X11 connection to {display}: {error}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        let screen = &connection.setup().roots[screen];
        let (root, white) = (screen.root, screen.white_pixel);
        let window = connection.generate_id().expect("a window id");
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
                &CreateWindowAux::new().background_pixel(white),
            )
            .expect("a window");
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
        Self { connection, window }
    }

    /// The window's size as the X server holds it.
    fn size(&self) -> (u16, u16) {
        let geometry = self
            .connection
            .get_geometry(self.window)
            .expect("a geometry request")
            .reply()
            .expect("the geometry");
        (geometry.width, geometry.height)
    }
}

/// Maximises an X11 window of a session whose bars the `pinned` fixture draws, with `paints` as the fixture's setting, and returns the
/// session once the window is maximised and the X server holds its size.
fn x11_maximised(paints: bool) -> Option<(Prefix, Gnoblin, X11Window)> {
    let extra = format!(
        "{FOUR}{KEYS}{MOTION}window-frames false\npinned {{\n    path \"{}\"\n    paints {paints}\n}}\n",
        std_plugins().pinned.display()
    );
    let (prefix, mut session, display) = x11_session_with(&extra)?;
    session.wait_log("the fixture made its bars", |line| line.contains("pinned: bars ready"));
    session.wait_chords_held(&bindings_of(KEYS));
    let x11 = X11Window::map(&display, "x11pinned", (420, 260));
    let window = placed(&mut session, "x11pinned");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(
        (window.x + window.width / 2.0) as u32,
        (window.y + window.height / 2.0) as u32,
    );
    pointer.click(BUTTON_LEFT);
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_UP);
    wait_settled(&mut session, "x11pinned", true);
    let want = (SCREEN.0 as u16, (f64::from(SCREEN.1) - FIXTURE_BAR_HEIGHT) as u16);
    session.wait_for("the X server holds the maximised size", |_| x11.size() == want);
    Some((prefix, session, x11))
}

#[test]
fn an_x11_window_shows_its_new_size_when_the_plugin_paints_no_picture_for_it_in_time() {
    // An X11 window's frame is held for the pictures of its bar as a Wayland window's is: with a plugin that never paints, the
    // maximise still reaches the X server after the wait, and the compositor says it waited the pictures out.
    let Some((_prefix, session, _x11)) = x11_maximised(false) else {
        return;
    };
    let lines = expiries(&session);
    assert!(
        !lines.is_empty(),
        "the compositor logged that it waited out the pictures of the X11 window: {}",
        session.log_text()
    );
}

#[test]
fn an_x11_window_is_told_its_new_size_once_the_plugin_has_painted_the_picture_for_it() {
    // `x11_maximised` returns once the X server holds the maximised size: a window whose frame waits for pictures still arrives.
    let Some((_prefix, mut session, _x11)) = x11_maximised(true) else {
        return;
    };
    assert!(session.exited().is_none(), "{}", session.log_text());
}
