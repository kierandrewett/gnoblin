//! A snap plays the window motion the way a maximise does: the compositor draws the window's picture along the curve from the
//! rectangle it shows to its tile, and a second motion that starts meanwhile turns it round from the rectangle on the screen.
//!
//! Two snaps are driven, each by what a person does: an edge snap (a `Super` drag that ends at the top edge of the screen, which
//! tiles the window to the whole work area, where the library's own drop would tile it) and a snap to a region (a key of the
//! `snapper` fixture, which calls `client_state.snap_to_region` as a shell's snap assist does). [`FrameRecorder`] copies every frame
//! the session draws, so each test reads the width of the window's picture in every frame on the software, GLES and Vulkan
//! renderers (a renderer the machine cannot create is skipped).
//!
//! # Failure modes
//!
//! 1. **A snap jumps.** The window lands on its tile in one frame, with no picture in between. Covered by
//!    `an_edge_snap_grows_along_the_motion_on_*` and `a_snap_to_a_region_moves_along_the_motion_on_*`.
//! 2. **A snap cannot be turned round.** A key that takes the window out of its snap while it moves jumps it to an end or has it
//!    finish first. Covered by `an_edge_snap_turns_round_*` and `a_snap_to_a_region_turns_round_*`.

use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crate::support::frames::{CellClient, FrameRecorder};
use crate::support::native_plugin::{Gnoblin, Home, Launch, Pointer, Prefix, Typist, bindings_of, std_plugins};

use super::bundled_plugins::FOUR;
use super::client_dnd::placed;
use super::desktop_windows::{NO_PINGS, SCREEN, rect_of};

/// The evdev codes of the keys the tests press.
const KEY_R: u32 = 19;
const KEY_DOWN: u32 = 108;
/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;

/// The keys: one snaps to the right half through the fixture, one takes the window out of its snap.
const KEYS: &str = "shortcuts {\n    region binding=\"Super+R\" call=\"snapper::region right\"\n    restore binding=\"Super+Down\" call=\"window-state::restore\"\n}\n";

/// The maximise motion, long enough that a debug build on a busy machine still copies several frames of it.
const MOTION: &str = "window-state {\n    maximize-motion true\n    maximize-duration 1200\n}\n";

/// How long the motion is, and the time the tests leave it, in milliseconds, for the compositor to draw it and for the window to rest.
const MOTION_MS: u64 = 1200;
const REST_MS: u64 = 1000;
/// How long after a snap the tests take the window out of it, partway through the motion.
const TURN_AFTER_MS: u64 = 300;

/// The character cell and the colour of the test window, as the compositor copies it (without its alpha).
const CELL: (i32, i32) = (6, 13);
const GREEN: u32 = 0x0020_a060;

/// The window the tests snap, as an app id.
const APP: &str = "snapping";

/// The columns the window's picture covers in a frame: its left edge and its right edge.
type Columns = (i32, i32);

/// The blocks of `config.kdl` on `renderer`.
fn config(renderer: &str) -> String {
    format!(
        "{NO_PINGS}{FOUR}compositor {{\n    renderer \"{renderer}\"\n}}\n{KEYS}{MOTION}snapper {{\n    path \"{}\"\n}}\n",
        std_plugins().snapper.display()
    )
}

/// Starts a session of the bundled plugins and the `snapper` fixture on `renderer`, and waits until it runs them. `None`, with the
/// reason printed, when the machine cannot create the renderer.
fn start(renderer: &str) -> Option<(Prefix, Gnoblin)> {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &config(renderer));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    let (ipc, wayland) = (session.ipc(), session.wayland());
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if UnixStream::connect(&ipc).is_ok() && wayland.exists() {
            break;
        }
        let log = session.log_text();
        if log.contains("the renderer could not be created") {
            let why: Vec<&str> = log
                .lines()
                .filter(|line| line.to_lowercase().contains(renderer) || line.contains("renderer"))
                .collect();
            eprintln!(
                "skipping: the {renderer} renderer cannot be created on this machine:\n{}",
                why.join("\n")
            );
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
    session.wait_log("the fixture is ready", |line| line.contains("snapper: ready"));
    session.wait_chords_held(&bindings_of(KEYS));
    Some((prefix, session))
}

/// What a test holds while it drives the window: the session, the keys, the pointer and the window's rectangle before any snap.
struct Rig {
    session: Gnoblin,
    keys: Typist,
    pointer: Pointer,
    floating: (f64, f64, f64, f64),
    _cells: CellClient,
}

/// Maps the test window and focuses it with a click.
fn rig(session: Gnoblin) -> Rig {
    let mut session = session;
    let cells = CellClient::map(&session.wayland(), APP, CELL, (300, 200), 0xff00_0000 | GREEN);
    let window = placed(&mut session, APP);
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(
        (window.x + window.width / 2.0) as u32,
        (window.y + window.height / 2.0) as u32,
    );
    pointer.click(BUTTON_LEFT);
    let keys = Typist::connect(&session.wayland());
    let floating = rect_of(&session, APP).expect("the window has a rectangle");
    Rig {
        session,
        keys,
        pointer,
        floating,
        _cells: cells,
    }
}

impl Rig {
    /// Copies every frame while `act` runs and for the motion and a rest after it, and returns the columns of the window's picture in
    /// each frame that shows it, in order, and where the tree holds the window at the end.
    fn recorded(&mut self, act: impl FnOnce(&mut Rig)) -> (Vec<Columns>, (f64, f64, f64, f64)) {
        let frames = FrameRecorder::start(&self.session.wayland(), |shot| shot.columns_of(&[GREEN]));
        act(self);
        std::thread::sleep(Duration::from_millis(MOTION_MS + REST_MS));
        let shown: Vec<Columns> = frames.finish().into_iter().flatten().collect();
        let end = rect_of(&self.session, APP).expect("the window has a rectangle");
        (shown, end)
    }

    /// [`Rig::recorded`] of `act`, a snap and a key that takes the window out of it a little later, made again when the window never
    /// left where it was: a compositor that a busy machine holds up for longer than the wait between the two handles both before it
    /// draws a frame, and such an attempt shows nothing of a turn. Three attempts, each leaving the window where it floated.
    fn turned_round(&mut self, what: &str, act: impl Fn(&mut Rig)) -> (Vec<Columns>, (f64, f64, f64, f64)) {
        let start = self.floating.2;
        for attempt in 1..=3 {
            let (shown, end) = self.recorded(&act);
            if widths(&shown)
                .iter()
                .any(|width| f64::from(*width) > start + f64::from(SLACK))
            {
                return (shown, end);
            }
            eprintln!(
                "{what}: attempt {attempt} drew no frame of the motion, so the compositor was held up: {:?}",
                widths(&shown)
            );
        }
        panic!("{what}: no attempt drew a frame of the motion");
    }

    /// `Super` and a left drag from the middle of the window to the top edge of the screen, and the button let go there.
    fn drag_to_the_top(&mut self) {
        let from = (
            (self.floating.0 + self.floating.2 / 2.0) as u32,
            (self.floating.1 + self.floating.3 / 2.0) as u32,
        );
        self.pointer.move_to(from.0, from.1);
        self.keys.hold_super();
        self.pointer.button(BUTTON_LEFT, true);
        for step in 1..=10_u32 {
            self.pointer.move_to(from.0, from.1 - from.1 * step / 10);
            std::thread::sleep(Duration::from_millis(20));
        }
        self.pointer.button(BUTTON_LEFT, false);
        self.keys.release_super();
    }
}

/// The widths of `shown`.
fn widths(shown: &[Columns]) -> Vec<i32> {
    shown.iter().map(|(left, right)| right - left).collect()
}

/// How many of `values` lie strictly between `from` and `to`.
fn between(values: &[i32], from: f64, to: f64) -> usize {
    let (low, high) = (from.min(to) as i32, from.max(to) as i32);
    values.iter().filter(|value| **value > low && **value < high).count()
}

/// A frame's edges are read off its pixels, and the stretched picture's edges land on whole pixels each: two pixels of slack.
const SLACK: i32 = 2;

fn rising(values: &[i32]) -> bool {
    values.windows(2).all(|pair| pair[1] >= pair[0] - SLACK)
}

fn falling(values: &[i32]) -> bool {
    values.windows(2).all(|pair| pair[1] <= pair[0] + SLACK)
}

fn near(value: Option<&i32>, want: f64) -> bool {
    value.is_some_and(|value| (f64::from(*value) - want).abs() <= f64::from(SLACK))
}

/// Asserts that `shown` is the window going from `from` to `to` along the motion: a frame between the two widths, never narrower
/// than the one before it when it grows (or wider when it shrinks), ending on `to`. The left edge goes the same way.
#[track_caller]
fn assert_a_motion(shown: &[Columns], from: (f64, f64), to: (f64, f64), what: &str) {
    let wide = widths(shown);
    assert!(
        between(&wide, from.0, to.0) >= 1,
        "{what}: no frame shows a width between {} and {}: {wide:?}",
        from.0,
        to.0
    );
    if to.0 >= from.0 {
        assert!(
            rising(&wide),
            "{what}: each frame at least as wide as the one before: {wide:?}"
        );
    } else {
        assert!(
            falling(&wide),
            "{what}: each frame at most as wide as the one before: {wide:?}"
        );
    }
    let lefts: Vec<i32> = shown.iter().map(|columns| columns.0).collect();
    if to.1 >= from.1 {
        assert!(rising(&lefts), "{what}: the left edge only moves right: {lefts:?}");
    } else {
        assert!(falling(&lefts), "{what}: the left edge only moves left: {lefts:?}");
    }
    assert!(
        near(wide.last(), to.0),
        "{what}: the last frame is the target width {}: {wide:?}",
        to.0
    );
}

/// Asserts that `shown` first moved away from `start` towards `target`, turned round partway (it never reached the target unless the
/// compositor was held up past the end of the motion), and came back to `start` exactly, with no frame outside that path.
#[track_caller]
fn assert_turned_round(shown: &[Columns], start: f64, target: f64, what: &str) {
    let wide = widths(shown);
    let growing = target > start;
    // The width furthest from the start is where the motion turned.
    let turn = wide
        .iter()
        .enumerate()
        .max_by_key(|(_, width)| if growing { **width } else { -**width })
        .map(|(at, _)| at)
        .expect("frames shown");
    let peak = f64::from(wide[turn]);
    assert!(
        (peak - start).abs() > f64::from(SLACK),
        "{what}: the window never left its start: {wide:?}"
    );
    if growing {
        assert!(
            rising(&wide[..=turn]) && falling(&wide[turn..]),
            "{what}: it only grew, then only shrank: {wide:?}"
        );
    } else {
        assert!(
            falling(&wide[..=turn]) && rising(&wide[turn..]),
            "{what}: it only shrank, then only grew: {wide:?}"
        );
    }
    assert!(
        wide.iter()
            .all(|width| f64::from(*width) >= start.min(target) - f64::from(SLACK)
                && f64::from(*width) <= start.max(target) + f64::from(SLACK)),
        "{what}: a frame outside the path between {start} and {target}: {wide:?}"
    );
    assert!(
        near(wide.last(), start),
        "{what}: it ends on its start width {start}: {wide:?}"
    );
}

fn region_snap_moves_along_the_motion(renderer: &str) {
    let Some((_prefix, session)) = start(renderer) else {
        return;
    };
    let mut rig = rig(session);
    let floating = rig.floating;
    let (shown, end) = rig.recorded(|rig| rig.keys.super_plus(KEY_R));
    eprintln!(
        "{renderer}: region snap, {} frames, widths {:?}, ends {end:?}",
        shown.len(),
        widths(&shown)
    );
    assert!(
        end.2 > floating.2 + 10.0,
        "the right half is wider than the window floats: {end:?}"
    );
    assert_a_motion(&shown, (floating.2, floating.0), (end.2, end.0), "a snap to a region");
    assert!(rig.session.exited().is_none(), "{}", rig.session.log_text());
}

fn region_snap_turns_round(renderer: &str) {
    let Some((_prefix, session)) = start(renderer) else {
        return;
    };
    let mut rig = rig(session);
    let floating = rig.floating;
    // The first snap is only to learn where the region is; the window is put back, and the motion is read on the second.
    let (_, tile) = rig.recorded(|rig| rig.keys.super_plus(KEY_R));
    let (_, back) = rig.recorded(|rig| rig.keys.super_plus(KEY_DOWN));
    assert_eq!(back, floating, "the window is back where it floated");
    // Snapped, and taken out of the snap partway through the motion: the picture turns round where it is on the screen, and goes back.
    let (shown, end) = rig.turned_round("a snap to a region", |rig| {
        rig.keys.super_plus(KEY_R);
        std::thread::sleep(Duration::from_millis(TURN_AFTER_MS));
        rig.keys.super_plus(KEY_DOWN);
    });
    eprintln!("{renderer}: region snap turned round, widths {:?}", widths(&shown));
    assert_eq!(end, floating, "the window ends where it floated");
    assert_turned_round(
        &shown,
        floating.2,
        tile.2,
        "a snap to a region turned round by an unsnap",
    );
    assert!(rig.session.exited().is_none(), "{}", rig.session.log_text());
}

fn edge_snap_grows_along_the_motion(renderer: &str) {
    let Some((_prefix, session)) = start(renderer) else {
        return;
    };
    let mut rig = rig(session);
    let floating = rig.floating;
    let (shown, end) = rig.recorded(Rig::drag_to_the_top);
    eprintln!(
        "{renderer}: edge snap, {} frames, widths {:?}, ends {end:?}",
        shown.len(),
        widths(&shown)
    );
    assert!(
        end.2 > floating.2 + 10.0,
        "the window fills the work area's width: {end:?}"
    );
    assert_a_motion(&shown, (floating.2, floating.0), (end.2, end.0), "an edge snap");
    assert!(rig.session.exited().is_none(), "{}", rig.session.log_text());
}

fn edge_snap_turns_round(renderer: &str) {
    let Some((_prefix, session)) = start(renderer) else {
        return;
    };
    let mut rig = rig(session);
    let floating = rig.floating;
    // The window goes up to the top edge and is let go; a little later a key takes it out of the snap again.
    let (shown, end) = rig.turned_round("an edge snap", |rig| {
        rig.drag_to_the_top();
        std::thread::sleep(Duration::from_millis(TURN_AFTER_MS));
        rig.keys.super_plus(KEY_DOWN);
    });
    eprintln!("{renderer}: edge snap turned round, widths {:?}", widths(&shown));
    // The window was dragged to the top edge, so it floats at the place the drag left it: its size is the same.
    assert_eq!(end.2, floating.2, "the window gets its size back: {end:?}");
    assert_turned_round(
        &shown,
        floating.2,
        f64::from(SCREEN.0),
        "an edge snap turned round by an unsnap",
    );
    assert!(rig.session.exited().is_none(), "{}", rig.session.log_text());
}

#[test]
fn a_snap_to_a_region_moves_along_the_motion_on_software() {
    region_snap_moves_along_the_motion("software");
}

#[test]
fn a_snap_to_a_region_moves_along_the_motion_on_gles() {
    region_snap_moves_along_the_motion("gles");
}

#[test]
fn a_snap_to_a_region_moves_along_the_motion_on_vulkan() {
    region_snap_moves_along_the_motion("vulkan");
}

#[test]
fn a_snap_to_a_region_turns_round_on_software() {
    region_snap_turns_round("software");
}

#[test]
fn a_snap_to_a_region_turns_round_on_gles() {
    region_snap_turns_round("gles");
}

#[test]
fn a_snap_to_a_region_turns_round_on_vulkan() {
    region_snap_turns_round("vulkan");
}

#[test]
fn an_edge_snap_grows_along_the_motion_on_software() {
    edge_snap_grows_along_the_motion("software");
}

#[test]
fn an_edge_snap_grows_along_the_motion_on_gles() {
    edge_snap_grows_along_the_motion("gles");
}

#[test]
fn an_edge_snap_grows_along_the_motion_on_vulkan() {
    edge_snap_grows_along_the_motion("vulkan");
}

#[test]
fn an_edge_snap_turns_round_on_software() {
    edge_snap_turns_round("software");
}

#[test]
fn an_edge_snap_turns_round_on_gles() {
    edge_snap_turns_round("gles");
}

#[test]
fn an_edge_snap_turns_round_on_vulkan() {
    edge_snap_turns_round("vulkan");
}
