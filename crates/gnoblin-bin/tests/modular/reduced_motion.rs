//! With reduced motion on, every window motion lands in the next frame, on every renderer, and turning the setting off and on in
//! `config.kdl` of the running session switches the curves back and forth with no restart.
//!
//! A real client (a window that draws its size 300 ms after it is asked, as a client does on a busy machine) is maximised and
//! restored with the buttons of the bundled titlebar, snapped and unsnapped with keys, and minimised with its titlebar's button and
//! brought back with Super+Shift+H. [`FrameRecorder`] copies every frame the session draws while each request plays, and reads the
//! columns the window's picture covers in each.
//!
//! # Failure modes
//!
//! 1. **A frame shows the window part of the way.** The compositor drew a curve, or the old picture at the new place, or a scale of
//!    it, where reduced motion asks for the target in the next frame. Covered by
//!    `with_reduced_motion_every_window_motion_lands_in_the_next_frame_on_*`.
//! 2. **A session that turns reduced motion off keeps landing at once, or one that turns it on keeps playing the curves.** The
//!    setting is read from the saved `config.kdl` at the time of each request. Covered by the same tests: the setting is turned off
//!    and the motions are drawn in between, then on again.

use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crate::support::frames::{CellClient, FrameRecorder, Shot};
use crate::support::native_plugin::{Gnoblin, Home, Launch, Pointer, Prefix, Typist, bindings_of, save_over};
use crate::support::{flag_of, snapshot};

use super::bundled_plugins::FOUR;
use super::client_dnd::placed;
use super::desktop_windows::{NO_PINGS, SCREEN, button_of, rect_of};
use super::shader_filter::accepted_document;

/// The evdev codes of the keys and the button the tests press.
const KEY_H: u32 = 35;
const KEY_L: u32 = 38;
const KEY_UP: u32 = 103;
const KEY_DOWN: u32 = 108;
const BUTTON_LEFT: u32 = 0x110;

/// The keys that maximise, restore and snap a window. Minimise is the titlebar's button, and Super+Shift+H brings a window back.
const KEYS: &str = "shortcuts {\n    maximise binding=\"Super+Up\" call=\"window-state::maximise\"\n    snap binding=\"Super+Shift+l\" call=\"window-state::snap left\"\n    restore binding=\"Super+Down\" call=\"window-state::restore\"\n}\n";

/// The character cell and the colour of the test window, as the compositor copies it (without its alpha).
const CELL: (i32, i32) = (6, 13);
const GREEN: u32 = 0x0020_a060;

/// How long the window's client waits to draw a size it was asked for: until then the compositor has only the old picture.
const LAG: Duration = Duration::from_millis(300);

/// How long a window motion lasts when it plays, in milliseconds: long enough that a software renderer on a busy machine, which
/// copies a frame every few hundred milliseconds, still copies frames in between.
const MOTION_MS: u64 = 3000;

/// How long to record after a request whose motion plays, until it has ended.
const MOTION_TAIL: Duration = Duration::from_millis(MOTION_MS + 500);

/// The `appearance` and `window-state` blocks of a user who asks for reduced motion (or not) with the window motion on. The curve is
/// a straight line, so that the few frames a busy machine copies are spread over the motion and none lands at its very end.
fn motion_blocks(reduced: bool) -> String {
    format!(
        "appearance {{\n    reduced-motion {reduced}\n}}\nwindow-state {{\n    maximize-motion true\n    maximize-duration {MOTION_MS}\n    maximize-easing \"linear\"\n}}\n"
    )
}

/// The `config.kdl` of the session on `renderer`.
fn config(renderer: &str, reduced: bool) -> String {
    format!(
        "{NO_PINGS}{FOUR}compositor {{\n    renderer \"{renderer}\"\n}}\n{KEYS}{}",
        motion_blocks(reduced)
    )
}

/// Starts a session of the bundled plugins on `renderer` with reduced motion on, and waits until it runs them. `None`, with the
/// reason printed, when the machine cannot create the renderer.
fn start(renderer: &str) -> Option<(Prefix, Gnoblin)> {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &config(renderer, true));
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
    session.wait_chords_held(&bindings_of(KEYS));
    Some((prefix, session))
}

/// Whether the main seat in the compositor's tree says reduced motion is on: the value the library reads. The tree leaves a false
/// value out of the snapshot.
fn seat_reduced(session: &Gnoblin) -> bool {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "seat")
        .flat_map(|node| node.props)
        .any(|prop| prop.key == "reduced_motion" && prop.value_bool)
}

/// Saves `config.kdl` with reduced motion on, and waits until the session's seat says so.
#[track_caller]
fn set_reduced(session: &mut Gnoblin, renderer: &str, reduced: bool) {
    save_over(&session.home().config().join("config.kdl"), &config(renderer, reduced));
    let deadline = Instant::now() + Duration::from_secs(30);
    while seat_reduced(session) != reduced {
        assert!(
            session.exited().is_none() && Instant::now() < deadline,
            "the seat did not say reduced motion is {reduced} within 30 s; the accepted document is {:?}",
            accepted_document(&session.ipc())
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The columns, as the first one and one past the last, that hold a pixel of the window's green or of green faded toward the desktop
/// behind it: a minimising window fades as it shrinks, and the colour a frame holds then is not the one the client drew. The
/// titlebar and the desktop have no green in them. `None` when no pixel is green.
fn green_columns(shot: &Shot<'_>) -> Option<(i32, i32)> {
    let (mut first, mut last) = (i32::MAX, 0);
    let mut row = 0;
    while shot.pixel(0, row).is_some() {
        let mut column = 0;
        while let Some(pixel) = shot.pixel(column, row) {
            let (red, green, blue) = ((pixel >> 16) & 0xff, (pixel >> 8) & 0xff, pixel & 0xff);
            if green >= 24 && green >= red + 16 && green >= blue + 16 {
                first = first.min(column);
                last = last.max(column + 1);
            }
            column += 1;
        }
        row += 4;
    }
    (last > 0).then_some((first, last))
}

/// The columns a window's rectangle covers.
fn columns(rect: (f64, f64, f64, f64)) -> (i32, i32) {
    (rect.0.round() as i32, (rect.0 + rect.2).round() as i32)
}

/// Whether a frame shows the columns `want` (or none, for `None`), to two pixels: the edges of a stretched picture are blended.
fn shows(frame: Option<(i32, i32)>, want: Option<(i32, i32)>) -> bool {
    match (frame, want) {
        (None, None) => true,
        (Some(seen), Some(want)) => (seen.0 - want.0).abs() <= 2 && (seen.1 - want.1).abs() <= 2,
        _ => false,
    }
}

/// Where the window's picture was before a request and where it is after it: columns, or none while it is not drawn.
#[derive(Clone, Copy, Debug)]
struct Leg {
    from: Option<(i32, i32)>,
    to: Option<(i32, i32)>,
}

/// The frames from the first one that shows the window where it was: the recorder's first copies can be the output before the
/// window is composed, and say nothing of the request that comes 300 ms after them.
#[track_caller]
fn from_rest<'a>(frames: &'a [Option<(i32, i32)>], leg: Leg, what: &str) -> &'a [Option<(i32, i32)>] {
    let start = frames.iter().position(|frame| shows(*frame, leg.from));
    start.map_or_else(
        || {
            panic!(
                "{what}: no frame shows the window where it was, {:?}: {frames:?}",
                leg.from
            )
        },
        |start| &frames[start..],
    )
}

/// Asserts that every frame shows the window where it was or where it landed, that the first frame that changes shows the landing,
/// and that the last frame shows it.
#[track_caller]
fn assert_lands_at_once(frames: &[Option<(i32, i32)>], leg: Leg, what: &str) {
    let frames = from_rest(frames, leg, what);
    assert!(
        frames
            .iter()
            .all(|frame| shows(*frame, leg.from) || shows(*frame, leg.to)),
        "{what}: a frame shows the window between {:?} and {:?}: {frames:?}",
        leg.from,
        leg.to
    );
    let first = frames.iter().find(|frame| !shows(**frame, leg.from));
    assert!(
        first.is_some_and(|frame| shows(*frame, leg.to)),
        "{what}: the first frame that changes shows the landing, {:?}: {frames:?}",
        leg.to
    );
    assert!(
        frames.last().is_some_and(|frame| shows(*frame, leg.to)),
        "{what}: the last frame shows the landing, {:?}: {frames:?}",
        leg.to
    );
}

/// Asserts that some frame shows the window between where it was and where it went: the curve is drawn.
#[track_caller]
fn assert_plays(frames: &[Option<(i32, i32)>], leg: Leg, what: &str) {
    let frames = from_rest(frames, leg, what);
    assert!(
        frames
            .iter()
            .any(|frame| frame.is_some() && !shows(*frame, leg.from) && !shows(*frame, leg.to)),
        "{what}: no frame shows the window between {:?} and {:?}: {frames:?}",
        leg.from,
        leg.to
    );
}

/// The session, the client and the input the steps use.
struct Desk {
    session: Gnoblin,
    cells: CellClient,
    keys: Typist,
    pointer: Pointer,
}

impl Desk {
    /// The rectangle of the window once it has held for 400 ms and the client has drawn its size.
    #[track_caller]
    fn settle(&mut self, what: &str) -> (f64, f64, f64, f64) {
        let mut held: Option<((f64, f64, f64, f64), Instant)> = None;
        let cells = &self.cells;
        self.session.wait_for(what, |session| {
            let Some(rect) = rect_of(session, "reduced").filter(|rect| rect.2 > 0.0) else {
                held = None;
                return false;
            };
            let drawn = cells.drawn();
            let ready = drawn.0 as f64 == rect.2;
            let since = match held {
                Some((before, since)) if before == rect && ready => since,
                _ => Instant::now(),
            };
            held = Some((rect, since));
            std::thread::sleep(Duration::from_millis(50));
            ready && since.elapsed() >= Duration::from_millis(400)
        });
        held.expect("a rectangle").0
    }

    /// Copies every frame while `request` runs and until the window has settled, and returns the columns of the window's picture in
    /// each.
    fn record(&mut self, request: impl FnOnce(&mut Self), settled: impl FnOnce(&mut Self)) -> Vec<Option<(i32, i32)>> {
        let frames = FrameRecorder::start(&self.session.wayland(), green_columns);
        // A copy or two of the window at rest.
        std::thread::sleep(Duration::from_millis(300));
        request(self);
        settled(self);
        // The settled window, copied: a software renderer on a busy machine takes a second or more to copy the frame that lands.
        std::thread::sleep(Duration::from_millis(1500));
        frames.finish()
    }

    /// Presses the titlebar button named by `icon`, waiting until the titlebar shows it.
    fn press_button(&mut self, icon: &str) {
        let mut button = None;
        self.session.wait_for(&format!("the titlebar has {icon}"), |session| {
            button = button_of(session, "reduced", icon);
            button.is_some()
        });
        let rect = button.expect("the button").1;
        self.pointer
            .move_to((rect.0 + rect.2 / 2.0) as u32, (rect.1 + rect.3 / 2.0) as u32);
        self.pointer.click(BUTTON_LEFT);
    }
}

/// Every window motion on `renderer`: instant with reduced motion on, drawn in between with it off, instant again with it on.
fn every_window_motion(renderer: &str) {
    let Some((_prefix, mut session)) = start(renderer) else {
        return;
    };
    let cells = CellClient::map_lagging(
        &session.wayland(),
        "reduced",
        CELL,
        (420, 260),
        0xff00_0000 | GREEN,
        LAG,
    );
    // Where the plugin places the window, read once it has held there: a window still at the corner it mapped at is not drawn yet.
    let window = placed(&mut session, "reduced");
    let floating = (window.x, window.y, window.width, window.height);
    let (keys, pointer) = (
        Typist::connect(&session.wayland()),
        Pointer::connect(&session.wayland(), SCREEN),
    );
    let mut desk = Desk {
        session,
        cells,
        keys,
        pointer,
    };
    desk.pointer.move_to(
        (floating.0 + floating.2 / 2.0) as u32,
        (floating.1 + floating.3 / 2.0) as u32,
    );
    desk.pointer.click(BUTTON_LEFT);
    let rest = Some(columns(floating));

    // Reduced motion on, every way a window changes its rectangle: each request lands in the next frame.
    assert!(seat_reduced(&desk.session), "the session starts reduced");
    let full = desk.step("the maximise button", true, rest, |desk| {
        desk.press_button("window-maximize-symbolic");
    });
    desk.step("the restore button", true, full, |desk| {
        desk.press_button("window-restore-symbolic");
    });
    let snapped = desk.step("Super+Shift+L", true, rest, |desk| desk.keys.super_shift_plus(KEY_L));
    desk.step("Super+Down out of the snap", true, snapped, |desk| {
        desk.keys.super_plus(KEY_DOWN);
    });
    desk.minimise_and_back(true, "reduced motion on");

    // Reduced motion off in the saved file: the curves are drawn, with no restart.
    set_reduced(&mut desk.session, renderer, false);
    let drawn_full = desk.step("the maximise button, motion on", false, rest, |desk| {
        desk.press_button("window-maximize-symbolic");
    });
    desk.step("the restore button, motion on", false, drawn_full, |desk| {
        desk.press_button("window-restore-symbolic");
    });
    desk.minimise_and_back(false, "reduced motion off");

    // On again: instant again, with no restart.
    set_reduced(&mut desk.session, renderer, true);
    desk.step("Super+Up with reduced motion on again", true, rest, |desk| {
        desk.keys.super_plus(KEY_UP);
    });
    desk.minimise_and_back(true, "reduced motion on again");
    assert!(desk.session.exited().is_none(), "{}", desk.session.log_text());
}

impl Desk {
    /// Records `press` from the window's rectangle `from` to the one it settles at, asserts that it lands in the next frame
    /// (`instant`) or that frames show it between, and returns the rectangle's columns.
    fn step(
        &mut self,
        what: &str,
        instant: bool,
        from: Option<(i32, i32)>,
        press: impl FnOnce(&mut Self),
    ) -> Option<(i32, i32)> {
        let frames = self.record(press, |desk| {
            std::thread::sleep(Duration::from_millis(200));
            desk.settle(&format!("{what}: the window settles"));
            if !instant {
                std::thread::sleep(MOTION_TAIL);
            }
        });
        let to = self.rect().map(columns);
        eprintln!("{what}: {frames:?}");
        let leg = Leg { from, to };
        if instant {
            assert_lands_at_once(&frames, leg, what);
        } else {
            assert_plays(&frames, leg, what);
        }
        to
    }

    /// The window's rectangle now.
    fn rect(&self) -> Option<(f64, f64, f64, f64)> {
        rect_of(&self.session, "reduced")
    }

    /// Minimises the window with its titlebar's button and brings it back with Super+Shift+H. With `instant` each lands in the next
    /// frame. Without it the minimise and the restore draw frames between.
    fn minimise_and_back(&mut self, instant: bool, what: &str) {
        let rest = self.rect().map(columns);
        let frames = self.record(
            |desk| desk.press_button("window-minimize-symbolic"),
            |desk| {
                desk.session.wait_for("the window is minimised", |session| {
                    flag_of(&session.ipc(), "reduced", "minimised")
                });
                std::thread::sleep(Duration::from_millis(1500));
            },
        );
        eprintln!("{what}, minimise: {frames:?}");
        let gone = Leg { from: rest, to: None };
        if instant {
            assert_lands_at_once(&frames, gone, &format!("{what}: the minimise button"));
        } else {
            assert_plays(&frames, gone, &format!("{what}: the minimise button"));
        }
        let frames = self.record(
            |desk| desk.keys.super_shift_plus(KEY_H),
            |desk| {
                desk.session.wait_for("the window is brought back", |session| {
                    !flag_of(&session.ipc(), "reduced", "minimised")
                });
                // A restore that plays lasts the whole motion.
                std::thread::sleep(if instant {
                    Duration::from_millis(1500)
                } else {
                    MOTION_TAIL
                });
            },
        );
        eprintln!("{what}, restore: {frames:?}");
        let back = Leg { from: None, to: rest };
        if instant {
            assert_lands_at_once(&frames, back, &format!("{what}: Super+Shift+H"));
        } else {
            assert_plays(&frames, back, &format!("{what}: Super+Shift+H"));
        }
    }
}

#[test]
fn with_reduced_motion_every_window_motion_lands_in_the_next_frame_on_software() {
    every_window_motion("software");
}

#[test]
fn with_reduced_motion_every_window_motion_lands_in_the_next_frame_on_gles() {
    every_window_motion("gles");
}

#[test]
fn with_reduced_motion_every_window_motion_lands_in_the_next_frame_on_vulkan() {
    every_window_motion("vulkan");
}
