//! Maximise and unmaximise, driven the way a person drives them: real GTK 4 and foot windows, a test window that draws whole
//! character cells in one colour ([`CellClient`]), a top bar and a dock that reserve exclusive zones, `safe-areas` holding
//! windows inside the area they leave, and the virtual pointer and keyboard.
//!
//! # Failure modes
//!
//! 1. **Unmaximise gives back a window that still fills the area** (gnoblin-pft4). A window that opened too big for the area
//!    was fitted to exactly the area by `safe-areas`, so it looked maximised; maximised and restored, it went back to that same
//!    rectangle, and no way of unmaximising seemed to work. Covered by
//!    `a_window_fitted_to_the_whole_area_unmaximises_to_a_smaller_window_every_way`.
//! 2. **A window an output shrink made smaller keeps that size when the output grows** (gnoblin-5kxe). Covered by
//!    `a_window_an_output_shrink_made_smaller_gets_its_size_back_when_the_output_grows`.
//! 3. **Maximise jumps, or its motion cannot turn round** (gnoblin-wt6q). With `maximize-motion true` the window grows and
//!    shrinks through sizes in between, a maximise while it shrinks turns it round from where it is, and the last size is the
//!    target exactly; with the default it jumps. Covered by `maximise_jumps_by_default_and_with_the_motion_grows_and_turns_round`
//!    (every size the client commits, and every rectangle the compositor publishes) and `foot_and_a_gtk_window_end_the_motion_on_the_target_and_are_configured_once_a_frame_at_most`.
//! 4. **A way of maximising or restoring does nothing.** The titlebar's double click and buttons, the window menu's Restore, the
//!    keys and a titlebar drag, with and without the motion. Covered by
//!    `foot_with_the_frames_titlebar_maximises_and_restores_every_way_with_and_without_the_motion`.
//! 5. **A maximised window dragged by the title bar its app draws does nothing** (#781). GTK asks to move its window when its header
//!    bar is dragged, and the move was refused for a maximised window. Covered by
//!    `a_maximised_gtk_window_dragged_by_its_header_bar_floats_under_the_pointer_and_follows`.

use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::support::frames::{CellClient, FrameRecorder};
use crate::support::native_plugin::{Gnoblin, Pointer, Prefix, Typist, bindings_of, save_over};
use crate::support::{Mapper, Watcher, flag_of};

use super::bundled_plugins::{FOUR, start};
use super::desktop_windows::{NO_PINGS, SCREEN, button_of, choose, rect_of, titlebar_of};

/// The evdev codes of the keys the tests press.
const KEY_SPACE: u32 = 57;
const KEY_UP: u32 = 103;
const KEY_DOWN: u32 = 108;
/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;
/// The right pointer button.
const BUTTON_RIGHT: u32 = 0x111;
/// The heights of the top bar and of the dock.
const BAR: f64 = 30.0;
const DOCK: f64 = 56.0;
/// The character cell and the colour of the test window.
const CELL: (i32, i32) = (6, 13);
const GREEN: u32 = 0x0020_a060;
/// The app id of gtk4-demo.
const GTK: &str = "org.gtk.Demo4";

type Rect4 = (f64, f64, f64, f64);

/// The keys that maximise (or restore) and restore the window that has the keyboard.
const KEYS: &str = "shortcuts {\n    maximise binding=\"Super+Up\" call=\"window-state::maximise\"\n    restore binding=\"Super+Down\" call=\"window-state::restore\"\n}\n";

/// The `config.kdl` of the sessions here: windows kept inside the area, the keys, the output at `scale`, and `extra`.
fn config(scale: f64, extra: &str) -> String {
    format!(
        "{NO_PINGS}{FOUR}safe-areas {{\n    keep-inside true\n}}\n{KEYS}output \"HEADLESS-1\" {{\n    scale {scale}\n}}\n{extra}"
    )
}

/// The `window-state` blocks that turn the motion on and leave it off.
const MOTION: &str = "window-state {\n    maximize-motion true\n}\n";
const STILL: &str = "window-state {\n    maximize-motion false\n}\n";

/// The work area of the output at `scale`: the output less the bar and the dock.
fn area(scale: f64) -> Rect4 {
    let (width, height) = (
        (f64::from(SCREEN.0) / scale).round(),
        (f64::from(SCREEN.1) / scale).round(),
    );
    (0.0, BAR, width, height - BAR - DOCK)
}

/// A session of the bundled plugins with the output at `scale`, a top bar and a dock, and `extra` in `config.kdl`.
fn barred(scale: f64, extra: &str) -> (Prefix, Gnoblin, Mapper) {
    let (prefix, mut session) = start(&config(scale, extra));
    session.wait_chords_held(&bindings_of(KEYS));
    let mut bars = Mapper::connect(&session.wayland());
    bars.map_bar("bar", BAR as u32);
    bars.map_dock("dock", DOCK as u32);
    wait_area(&mut session, scale);
    (prefix, session, bars)
}

/// Waits until the output's area is the one at `scale`: a saved scale reaches the screen a turn or more later.
fn wait_area(session: &mut Gnoblin, scale: f64) {
    let want = area(scale);
    let wanted = [want.0, want.1, want.2, want.3];
    session.wait_for(&format!("the work area is {want:?}"), |session| {
        crate::support::snapshot(&session.ipc())
            .into_iter()
            .filter(|node| node.class == "screen")
            .flat_map(|node| node.props)
            .any(|prop| prop.key == "area" && prop.value_list == wanted)
    });
}

/// Saves `config.kdl` with the output at `scale` and `extra`, and waits for the area.
fn rescale(session: &mut Gnoblin, scale: f64, extra: &str) {
    save_over(&session.home().config().join("config.kdl"), &config(scale, extra));
    wait_area(session, scale);
}

/// Whether `program` is on `PATH`.
fn installed(program: &str) -> bool {
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

/// A client process the test started, with everything it started, killed when the test ends.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", self.0.id())])
            .status();
        let _ = self.0.wait();
    }
}

/// Starts `program` with `args` as a Wayland client of `session`, on a session bus of its own, with `env` added. Its error output
/// goes to `PROGRAM.log` in the session's home ([`client_log`]).
fn run(session: &Gnoblin, program: &str, args: &[&str], env: &[(&str, &str)]) -> Started {
    // A toolkit app finds its settings schemas and icons under the system's data directories, and registers on a session bus.
    let mut command = Command::new("dbus-run-session");
    command.arg("--").arg(program).args(args);
    for (key, value) in session.home().environment() {
        command.env(key, value);
    }
    let log = std::fs::File::create(session.home().root().join(format!("{program}.log"))).expect("a log file");
    command
        .env("XDG_DATA_DIRS", "/usr/local/share:/usr/share")
        .env("WAYLAND_DISPLAY", session.wayland())
        .env("GDK_BACKEND", "wayland")
        .env_remove("DISPLAY")
        .envs(env.iter().copied())
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log));
    Started(
        command
            .spawn()
            .unwrap_or_else(|error| panic!("{program} starts: {error}")),
    )
}

/// What `program` wrote to its error output so far.
fn client_log(session: &Gnoblin, program: &str) -> String {
    std::fs::read_to_string(session.home().root().join(format!("{program}.log"))).unwrap_or_default()
}

/// The rectangle of `app` once it has held for 400 ms, and whether it is maximised; fails naming `what`.
fn settled(session: &mut Gnoblin, app: &str, what: &str) -> (Rect4, bool) {
    let mut held: Option<((Rect4, bool), Instant)> = None;
    session.wait_for(what, |session| {
        let Some(rect) = rect_of(session, app).filter(|rect| rect.2 > 0.0) else {
            held = None;
            return false;
        };
        let now = (rect, flag_of(&session.ipc(), app, "maximised"));
        let since = match held {
            Some((before, since)) if before == now => since,
            _ => Instant::now(),
        };
        held = Some((now, since));
        // A snapshot is work for the compositor: read it a few times a second.
        std::thread::sleep(Duration::from_millis(50));
        since.elapsed() >= Duration::from_millis(400)
    });
    held.expect("a rectangle").0
}

/// Waits until `app` is maximised (`maximised`) or not, and its rectangle holds; returns the rectangle.
fn wait_state(session: &mut Gnoblin, app: &str, maximised: bool, what: &str) -> Rect4 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (rect, now) = settled(session, app, what);
        if now == maximised {
            return rect;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: {app} is still {} at {rect:?}\n{}",
            if now { "maximised" } else { "floating" },
            session.log_text()
        );
    }
}

/// Whether `rect` lies inside `area` and is narrower and shorter than it: a window that does not look maximised.
fn smaller_inside(rect: Rect4, area: Rect4) -> bool {
    rect.0 >= area.0
        && rect.1 >= area.1
        && rect.0 + rect.2 <= area.0 + area.2
        && rect.1 + rect.3 <= area.1 + area.3
        && rect.2 < area.2
        && rect.3 < area.3
}

/// The height of the titlebar `window-frames` draws over the window of `app` (its buffer above the window's node), or 0 for a window
/// that draws its own.
fn titlebar_height(session: &Gnoblin, app: &str) -> f64 {
    let Some(window) = super::desktop_windows::window_of(session, app) else {
        return 0.0;
    };
    let y = |node: &gnoblin_proto::tree::snapshot_node::Properties| {
        node.props
            .iter()
            .find(|prop| prop.key == "y")
            .map_or(0.0, |prop| prop.value_double)
    };
    crate::support::snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "buffer" && node.parent == window.id)
        .map(|node| -y(&node))
        .fold(0.0, f64::max)
}

/// The content rectangle of a maximised window of `app` on the output at `scale`: the work area under its titlebar.
fn filled(session: &Gnoblin, app: &str, scale: f64) -> Rect4 {
    let room = area(scale);
    let top = titlebar_height(session, app);
    (room.0, room.1 + top, room.2, room.3 - top)
}

/// Clicks twice at `at`, as a double click.
fn double_click(pointer: &mut Pointer, at: (u32, u32)) {
    pointer.move_to(at.0, at.1);
    pointer.click(BUTTON_LEFT);
    std::thread::sleep(Duration::from_millis(60));
    pointer.click(BUTTON_LEFT);
}

/// Super and a drag with `button` from `from` by `by`: a left drag moves, a right drag resizes.
fn super_drag(keys: &mut Typist, pointer: &mut Pointer, button: u32, from: (u32, u32), by: (i32, i32)) {
    pointer.move_to(from.0, from.1);
    keys.hold_super();
    pointer.button(button, true);
    for step in 1..=10 {
        let along = |origin: u32, total: i32| (i64::from(origin) + i64::from(total) * step / 10) as u32;
        pointer.move_to(along(from.0, by.0), along(from.1, by.1));
        std::thread::sleep(Duration::from_millis(20));
    }
    pointer.button(button, false);
    keys.release_super();
}

/// The middle of a rectangle, as pointer coordinates.
fn middle(rect: Rect4) -> (u32, u32) {
    ((rect.0 + rect.2 / 2.0) as u32, (rect.1 + rect.3 / 2.0) as u32)
}

/// Starts gtk4-demo and waits until its window holds a rectangle.
fn gtk_window(session: &mut Gnoblin, env: &[(&str, &str)]) -> (Started, Rect4) {
    let started = run(session, "gtk4-demo", &[], env);
    let mut opened = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while opened.is_none() {
        assert!(
            Instant::now() < deadline,
            "gtk4-demo never opened a window: {}",
            client_log(session, "gtk4-demo")
        );
        opened = rect_of(session, GTK);
        std::thread::sleep(Duration::from_millis(100));
    }
    let (rect, _) = settled(session, GTK, "gtk4-demo's window holds its place");
    (started, rect)
}

#[test]
fn a_window_fitted_to_the_whole_area_unmaximises_to_a_smaller_window_every_way() {
    // gnoblin-pft4: GTK 4 opens gtk4-demo at 800 by 600, bigger than the area a 640 by 480 output leaves between the bar and
    // the dock, so `safe-areas` fits it to the whole area. Restored from maximised by each way there is, it now comes back
    // smaller than the area, inside it: by the keys, by the header bar's double click (the client's own requests), by the window
    // menu, and by a Super+drag. Then maximised while the output shrinks and restored while it is small, it fits the small area.
    if !installed("gtk4-demo") || !installed("dbus-run-session") {
        eprintln!("skipping: gtk4-demo or dbus-run-session is not on PATH");
        return;
    }
    let scale = 1.6;
    let (_prefix, mut session, _bars) = barred(scale, "");
    let room = area(scale);
    let (_gtk, opened) = gtk_window(&mut session, &[]);
    assert_eq!(opened, room, "the window too big for the area is fitted to all of it");
    let mut keys = Typist::connect(&session.wayland());
    // The pointer's extent is the output's logical size.
    let mut pointer = Pointer::connect(&session.wayland(), (room.2 as u32, (room.3 + BAR + DOCK) as u32));
    pointer.move_to(middle(opened).0, middle(opened).1);
    pointer.click(BUTTON_LEFT);

    // The keys.
    keys.super_plus(KEY_UP);
    assert_eq!(wait_state(&mut session, GTK, true, "Super+Up maximises"), room);
    keys.super_plus(KEY_DOWN);
    let restored = wait_state(&mut session, GTK, false, "Super+Down restores");
    assert!(
        smaller_inside(restored, room),
        "Super+Down gives a smaller window inside the area: {restored:?} in {room:?}"
    );

    // The header bar's double click: GTK asks to maximise and to unmaximise.
    keys.super_plus(KEY_UP);
    wait_state(&mut session, GTK, true, "Super+Up maximises again");
    let header = |rect: Rect4| ((rect.0 + rect.2 / 2.0) as u32, (rect.1 + 16.0) as u32);
    double_click(&mut pointer, header(room));
    let restored = wait_state(&mut session, GTK, false, "the header bar's double click restores");
    assert!(smaller_inside(restored, room), "{restored:?} in {room:?}");
    double_click(&mut pointer, header(restored));
    assert_eq!(
        wait_state(&mut session, GTK, true, "the header bar's double click maximises"),
        room
    );

    // The window menu, opened with Alt+space.
    keys.alt_plus(KEY_SPACE);
    choose(&mut session, &mut pointer, "Restore");
    let restored = wait_state(&mut session, GTK, false, "the window menu's Restore restores");
    assert!(smaller_inside(restored, room), "{restored:?} in {room:?}");

    // A Super+drag takes the maximised window out at its smaller size, under the pointer.
    keys.super_plus(KEY_UP);
    wait_state(&mut session, GTK, true, "Super+Up maximises a third time");
    super_drag(&mut keys, &mut pointer, BUTTON_LEFT, middle(room), (40, 30));
    let dragged = wait_state(&mut session, GTK, false, "the Super+drag restores");
    assert!(
        dragged.2 < room.2 && dragged.3 < room.3,
        "the dragged window is narrower and shorter than the area: {dragged:?}"
    );

    // Maximised while the output shrinks, restored while it is small: inside the small area, and smaller than it.
    keys.super_plus(KEY_UP);
    wait_state(&mut session, GTK, true, "Super+Up maximises a fourth time");
    rescale(&mut session, 2.0, "");
    let small = area(2.0);
    assert_eq!(
        wait_state(&mut session, GTK, true, "the maximised window follows the small area"),
        small
    );
    keys.super_plus(KEY_DOWN);
    let restored = wait_state(&mut session, GTK, false, "Super+Down restores on the small output");
    assert!(smaller_inside(restored, small), "{restored:?} in {small:?}");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_window_an_output_shrink_made_smaller_gets_its_size_back_when_the_output_grows() {
    // gnoblin-5kxe: an output that shrinks fits the windows on it to its smaller area; when it grows again, a window nobody moved
    // or resized meanwhile gets back the rectangle it had. One that was moved keeps what it has.
    if !installed("gtk4-demo") || !installed("dbus-run-session") {
        eprintln!("skipping: gtk4-demo or dbus-run-session is not on PATH");
        return;
    }
    let (_prefix, mut session, _bars) = barred(1.0, "");
    let (_gtk, own) = gtk_window(&mut session, &[]);
    assert_eq!((own.2, own.3), (800.0, 600.0), "gtk4-demo opens at its own size");

    rescale(&mut session, 2.0, "");
    let small = area(2.0);
    let (fitted, _) = settled(&mut session, GTK, "the window is fitted to the small area");
    assert_eq!(fitted, small, "fitted to the small area");
    rescale(&mut session, 1.0, "");
    let (back, _) = settled(&mut session, GTK, "the window settles when the output grows");
    assert_eq!(back, own, "the output grew: the window has its own rectangle again");

    // Shrunk again, then resized by hand: the window is the user's now, and keeps its size when the output grows.
    rescale(&mut session, 2.0, "");
    session.wait_for("the window is drawn fitted to the small area again", |session| {
        rect_of(session, GTK) == Some(small)
    });
    let (fitted, _) = settled(&mut session, GTK, "the window is fitted to the small area again");
    assert_eq!(fitted, small, "fitted to the small area again");
    let mut keys = Typist::connect(&session.wayland());
    // The pointer's extent is the output's logical size.
    let mut pointer = Pointer::connect(&session.wayland(), (512, 384));
    let corner = ((fitted.0 + fitted.2 - 30.0) as u32, (fitted.1 + fitted.3 - 30.0) as u32);
    super_drag(&mut keys, &mut pointer, BUTTON_RIGHT, corner, (-100, -80));
    // The drag ends 100 by 80 smaller than it started. A loaded client may hold a size from the middle of the drag for a while
    // before it draws the last one, so wait for the end size, then for the window to hold it.
    let end = (fitted.2 - 100.0, fitted.3 - 80.0);
    session.wait_for(&format!("the window is {end:?} after the resize"), |session| {
        rect_of(session, GTK).is_some_and(|rect| (rect.2, rect.3) == end)
    });
    let (resized, _) = settled(&mut session, GTK, "the window rests after the resize");
    assert!(
        resized.2 < fitted.2,
        "the Super+right drag made it smaller: {resized:?}"
    );
    rescale(&mut session, 1.0, "");
    let (kept, _) = settled(&mut session, GTK, "the window settles when the output grows again");
    assert_eq!(
        (kept.2, kept.3),
        (resized.2, resized.3),
        "a window resized by hand keeps its size"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Presses each of `chords` (Super and a key, then a wait of so many milliseconds), waits until `app` is maximised (`maximised`) or
/// not and holds still. Returns the widths `cells` committed meanwhile, the widths the compositor published for the window, and the
/// widths of the picture the compositor drew on the screen (every frame it copied), each in order and once where one repeats. The
/// client is asked the size a motion ends at, once, so what it committed and what was published are the sizes of the ends of the
/// motion; the window is drawn stretched through the sizes in between.
fn recorded(
    session: &mut Gnoblin,
    keys: &mut Typist,
    cells: &CellClient,
    chords: &[(u32, u64)],
    app: &str,
    maximised: bool,
) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
    let watcher = Watcher::attach(&session.ipc());
    let from = cells.drawn_sizes().len();
    let frames = FrameRecorder::start(&session.wayland(), |shot| {
        shot.columns_of(&[GREEN]).map(|(left, right)| right - left)
    });
    for (key, after_ms) in chords {
        keys.super_plus(*key);
        std::thread::sleep(Duration::from_millis(*after_ms));
    }
    // The tree is not read while the motion plays: a snapshot of it is work for the compositor too.
    std::thread::sleep(Duration::from_millis(800));
    wait_state(session, app, maximised, "the motion ends");
    // A loaded client reads its configures late: the sizes are read once the last size it drew is the one the window has.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let now = rect_of(session, app);
        if now.is_some_and(|rect| cells.drawn_sizes()[from..].last().map(|size| f64::from(size.0)) == Some(rect.2)) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the client draws the size the motion ended on, {now:?}: it drew {:?}, published {:?}",
            &cells.drawn_sizes()[from..],
            watcher.shapes(app)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // A last copy or two of the settled window.
    std::thread::sleep(Duration::from_millis(200));
    let shown: Vec<i32> = frames.finish().into_iter().flatten().collect();
    let drawn: Vec<i32> = cells.drawn_sizes()[from..].iter().map(|size| size.0).collect();
    let published: Vec<i32> = watcher.shapes(app).iter().map(|shape| shape.2 as i32).collect();
    (once(&drawn), once(&published), once(&shown))
}

/// `values` in order, each once where it repeats.
fn once(values: &[i32]) -> Vec<i32> {
    let mut seen: Vec<i32> = Vec::new();
    for value in values {
        if seen.last() != Some(value) {
            seen.push(*value);
        }
    }
    seen
}

/// How many of `widths` lie strictly between `from` and `to`.
fn between(widths: &[i32], from: f64, to: f64) -> usize {
    let (low, high) = (from.min(to) as i32, from.max(to) as i32);
    widths.iter().filter(|width| **width > low && **width < high).count()
}

#[test]
fn maximise_jumps_by_default_and_with_the_motion_is_asked_the_final_size_once_and_drawn_along_the_curve() {
    // gnoblin-wt6q. The test window answers each configure at once and records every size it commits. By default a maximise is one
    // jump, in what the client draws, in what the compositor publishes and in the frames on the screen. With `maximize-motion true`
    // the client is still asked the final size once, so it and the published geometry have no size in between; the compositor draws
    // the client's picture stretched through the sizes in between, each at least as wide as the one before, and the frames end on
    // the target. An unmaximise that a maximise turns round 100 ms in shrinks part of the way on the screen and grows back, never
    // down to its floating size (or, when the compositor handles the second press only after the restore ended, shrinks to it and
    // grows back over a whole leg). The motion is driven by time: when the compositor stalls it draws fewer frames, but it still
    // ends on time and on its target. So the test asks for at least one size in between, not a number of them.
    let (_prefix, mut session, _bars) = barred(1.0, STILL);
    let cells = CellClient::map(&session.wayland(), "glide", CELL, (420, 260), 0xff00_0000 | GREEN);
    // Read where the window floats only once it has been fitted inside the work area, below the bar.
    let inside = filled(&session, "glide", 1.0);
    session.wait_for("the test window is inside the work area", |session| {
        rect_of(session, "glide").is_some_and(|rect| rect.2 > 0.0 && rect.0 >= inside.0 && rect.1 >= inside.1)
    });
    let (floating, _) = settled(&mut session, "glide", "the test window is placed");
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(middle(floating).0, middle(floating).1);
    pointer.click(BUTTON_LEFT);
    let full = filled(&session, "glide", 1.0);
    // A frame's width is read off its pixels, and the stretched picture's edges land on whole pixels each: two pixels of slack.
    let rising = |widths: &[i32]| widths.windows(2).all(|pair| pair[1] >= pair[0] - 2);
    let falling = |widths: &[i32]| widths.windows(2).all(|pair| pair[1] <= pair[0] + 2);
    let near = |width: Option<&i32>, want: f64| width.is_some_and(|width| (f64::from(*width) - want).abs() <= 2.0);

    // By default: one jump each way, in what the client draws, what the compositor publishes and what it draws on the screen.
    for (key, maximised) in [(KEY_UP, true), (KEY_DOWN, false)] {
        let (drawn, published, shown) = recorded(&mut session, &mut keys, &cells, &[(key, 0)], "glide", maximised);
        assert_eq!(
            between(&drawn, floating.2, full.2) + between(&published, floating.2, full.2),
            0,
            "without the motion the window never has a size in between: drawn {drawn:?}, published {published:?}"
        );
        assert_eq!(
            between(&shown, floating.2 + 2.0, full.2 - 2.0),
            0,
            "and no frame shows one: {shown:?}"
        );
    }

    // With the motion: the client is asked the final size once, and the frames grow through the sizes in between, each at least as
    // wide as the one before, and end filling the area exactly.
    save_over(&session.home().config().join("config.kdl"), &config(1.0, MOTION));
    std::thread::sleep(Duration::from_millis(700));
    let (drawn, published, shown) = recorded(&mut session, &mut keys, &cells, &[(KEY_UP, 0)], "glide", true);
    eprintln!("glide grows: drawn {drawn:?}, published {published:?}, shown {shown:?}");
    assert_eq!(
        between(&drawn, floating.2, full.2) + between(&published, floating.2, full.2),
        0,
        "the client is asked the final size at once: drawn {drawn:?}, published {published:?}"
    );
    assert_eq!(
        drawn.last(),
        Some(&(full.2 as i32)),
        "the last size drawn is the target"
    );
    assert!(
        between(&shown, floating.2 + 2.0, full.2 - 2.0) >= 1,
        "a frame shows a size in between: {shown:?}"
    );
    assert!(
        rising(&shown),
        "each frame at least as wide as the one before: {shown:?}"
    );
    assert!(near(shown.last(), full.2), "the last frame is the target: {shown:?}");
    assert_eq!(
        rect_of(&session, "glide"),
        Some(full),
        "the tree holds the work area exactly"
    );

    // Restored, and maximised again 100 ms in: it turns round where it is drawn, and never gets back to its floating size. How far
    // down the window got is the speed of the renderer, not a property of the motion: a software renderer on a busy machine draws a
    // frame in a tenth of a second or more, and a turn that the compositor handles before its second frame starts from the first one
    // (a pixel or two down), so the window grows straight back. When the compositor is held up so long that it handles the second
    // press after the restore ended, the restore is a whole leg down and the maximise a whole leg up, which the narrowest frame tells.
    // Whichever it is, the frames only shrink and then only grow. The client is asked only the floating size and then the full one.
    let (drawn, published, shown) = recorded(
        &mut session,
        &mut keys,
        &cells,
        &[(KEY_DOWN, 100), (KEY_UP, 0)],
        "glide",
        true,
    );
    eprintln!("glide turns round: drawn {drawn:?}, published {published:?}, shown {shown:?}");
    assert_eq!(
        between(&drawn, floating.2, full.2) + between(&published, floating.2, full.2),
        0,
        "no size in between is asked: drawn {drawn:?}, published {published:?}"
    );
    let narrowest = *shown.iter().min().expect("frames shown");
    let turn = shown.iter().position(|width| *width == narrowest).expect("the turn");
    if f64::from(narrowest) <= floating.2 + 2.0 {
        assert!(
            near(Some(&narrowest), floating.2),
            "the restore ended on the floating size before the maximise: {shown:?}"
        );
    }
    assert!(
        falling(&shown[..=turn]) && rising(&shown[turn..]),
        "it only shrank, then only grew: {shown:?}"
    );
    assert!(near(shown.last(), full.2), "the last frame is the target: {shown:?}");
    assert_eq!(
        drawn.last(),
        Some(&(full.2 as i32)),
        "the last size drawn is the target"
    );
    assert_eq!(
        rect_of(&session, "glide"),
        Some(full),
        "and the tree ends on the work area exactly"
    );

    // Restored to the end: the frames shrink through the sizes in between to the floating rectangle exactly.
    let (drawn, published, shown) = recorded(&mut session, &mut keys, &cells, &[(KEY_DOWN, 0)], "glide", false);
    eprintln!("glide shrinks: drawn {drawn:?}, published {published:?}, shown {shown:?}");
    assert_eq!(
        between(&drawn, floating.2, full.2) + between(&published, floating.2, full.2),
        0,
        "the client is asked the floating size at once: drawn {drawn:?}, published {published:?}"
    );
    assert!(
        between(&shown, floating.2 + 2.0, full.2 - 2.0) >= 1,
        "a frame shows a size in between: {shown:?}"
    );
    assert!(
        falling(&shown),
        "each frame at most as wide as the one before: {shown:?}"
    );
    assert!(
        near(shown.last(), floating.2),
        "the last frame is the floating one: {shown:?}"
    );
    assert_eq!(
        drawn.last(),
        Some(&(floating.2 as i32)),
        "the last size drawn is the floating one"
    );
    assert_eq!(rect_of(&session, "glide"), Some(floating), "it ends where it floated");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The `config.kdl` blocks of a user who asked for reduced motion, with the window motion on.
const REDUCED: &str = "appearance {\n    reduced-motion true\n}\nwindow-state {\n    maximize-motion true\n}\n";

#[test]
fn with_reduced_motion_a_maximise_and_an_unmaximise_land_at_once_whatever_the_client_is_slow_to_draw() {
    // The window is configured with the size it lands on at once, and its client draws it 600 ms later, as a client does on a busy
    // machine. Until then the compositor has only the picture of the old size. Every frame must show the window where it was or
    // where it landed: the first frame after the key shows the landing rectangle (the old picture stretched to it), and none shows
    // the old picture at its old size at the new corner, or any rectangle in between.
    let (_prefix, mut session, _bars) = barred(1.0, REDUCED);
    let lag = Duration::from_millis(600);
    let cells = CellClient::map_lagging(
        &session.wayland(),
        "landing",
        CELL,
        (420, 260),
        0xff00_0000 | GREEN,
        lag,
    );
    let inside = filled(&session, "landing", 1.0);
    session.wait_for("the test window is inside the work area", |session| {
        rect_of(session, "landing").is_some_and(|rect| rect.2 > 0.0 && rect.0 >= inside.0 && rect.1 >= inside.1)
    });
    let (placed, _) = settled(&mut session, "landing", "the test window is placed");
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(middle(placed).0, middle(placed).1);
    pointer.click(BUTTON_LEFT);
    // A window at the corner of the work area would leave nothing to tell the old picture at the new corner from the rectangle the
    // window left, so it is moved to the middle of the area first.
    super_drag(&mut keys, &mut pointer, BUTTON_LEFT, middle(placed), (200, 120));
    let (floating, _) = settled(&mut session, "landing", "the test window is moved");
    assert!(
        floating.0 >= placed.0 + 100.0 && floating.1 >= placed.1 + 60.0,
        "the window moved away from the corner: {placed:?} to {floating:?}"
    );
    let full = filled(&session, "landing", 1.0);
    let columns = |rect: Rect4| (rect.0.round() as i32, (rect.0 + rect.2).round() as i32);
    let (rest, end) = (columns(floating), columns(full));
    // A frame's columns are read off its pixels, and the edges of a stretched picture are blended: two pixels of slack.
    let at = |seen: (i32, i32), want: (i32, i32)| (seen.0 - want.0).abs() <= 2 && (seen.1 - want.1).abs() <= 2;

    for (key, maximised, from, to, size) in [
        (KEY_UP, true, rest, end, full.2),
        (KEY_DOWN, false, end, rest, floating.2),
    ] {
        let frames = FrameRecorder::start(&session.wayland(), |shot| shot.columns_of(&[GREEN]));
        std::thread::sleep(Duration::from_millis(300));
        keys.super_plus(key);
        wait_state(&mut session, "landing", maximised, "the window lands");
        let deadline = Instant::now() + Duration::from_secs(20);
        while cells.drawn().0 != size as i32 {
            assert!(
                Instant::now() < deadline,
                "the client draws {size} wide: it drew {:?}",
                cells.drawn_sizes()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // A last copy or two of the settled window.
        std::thread::sleep(Duration::from_millis(300));
        let seen: Vec<(i32, i32)> = frames.finish().into_iter().flatten().collect();
        eprintln!("reduced motion, maximised {maximised}: from {from:?} to {to:?}, frames {seen:?}");
        assert!(
            seen.iter().all(|columns| at(*columns, from) || at(*columns, to)),
            "each frame shows the window where it was, {from:?}, or where it landed, {to:?}: {seen:?}"
        );
        let first = seen.iter().find(|columns| !at(**columns, from));
        assert!(
            first.is_some_and(|columns| at(*columns, to)),
            "the first frame that changes shows the landing rectangle, {to:?}: {seen:?}"
        );
        assert!(
            seen.last().is_some_and(|columns| at(*columns, to)),
            "the last frame is the landing rectangle, {to:?}: {seen:?}"
        );
        let landed = seen.iter().filter(|columns| at(**columns, to)).count();
        assert!(landed >= 1, "the landing rectangle is shown: {seen:?}");
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_duration_and_the_easing_of_the_config_set_how_long_and_how_far_along_the_motion_is() {
    // `maximize-duration 2500` is ten times the default: 1200 ms in, the picture on the screen is part of the way, and the window
    // ends on the work area exactly. The tree holds the work area from the key press (the client is asked that size at once), so
    // the way along is read off the frames the compositor copies. The curve's values are held to the millisecond by the unit tests
    // of `glide.rs` and the policy test; this proves the keys reach the library. Only a compositor held up for 1.3 s would find the
    // motion over.
    let (_prefix, mut session, _bars) = barred(
        1.0,
        "window-state {\n    maximize-motion true\n    maximize-duration 2500\n    maximize-easing \"ease-out-quad\"\n}\n",
    );
    let _cells = CellClient::map(&session.wayland(), "stretch", CELL, (420, 260), 0xff00_0000 | GREEN);
    let inside = filled(&session, "stretch", 1.0);
    session.wait_for("the test window is inside the work area", |session| {
        rect_of(session, "stretch").is_some_and(|rect| rect.2 > 0.0 && rect.0 >= inside.0 && rect.1 >= inside.1)
    });
    let (floating, _) = settled(&mut session, "stretch", "the test window is placed");
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(middle(floating).0, middle(floating).1);
    pointer.click(BUTTON_LEFT);
    let full = filled(&session, "stretch", 1.0);
    let frames = FrameRecorder::start(&session.wayland(), |shot| {
        shot.columns_of(&[GREEN]).map(|(left, right)| right - left)
    });
    keys.super_plus(KEY_UP);
    std::thread::sleep(Duration::from_millis(1200));
    let shown: Vec<i32> = frames.finish().into_iter().flatten().collect();
    let width = f64::from(*shown.last().expect("a frame of the window"));
    assert!(
        width > floating.2 + 2.0 && width < full.2 - 2.0,
        "1200 ms into 2500 the picture is part of the way: {width} wide, from {} to {}",
        floating.2,
        full.2
    );
    wait_state(&mut session, "stretch", true, "the motion ends");
    std::thread::sleep(Duration::from_millis(3000));
    assert_eq!(
        rect_of(&session, "stretch"),
        Some(full),
        "it ends on the work area exactly"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_duration_the_library_refuses_is_reported_at_its_key_and_the_default_applies() {
    // The range of `maximize-duration` is the library's, the same for the config and for a plugin that sets the property: the
    // plugin passes the number on and reports the library's refusal at the key's line.
    let (_prefix, mut session, _bars) = barred(
        1.0,
        "window-state {\n    maximize-motion true\n    maximize-duration 20000\n}\n",
    );
    session.wait_for("the refusal is reported", |session| {
        session.log_text().contains("`maximize-duration` is refused")
    });
    let log = session.log_text();
    assert!(log.contains("from 1 to 10000, got 20000"), "{log}");
    assert!(log.contains("config.kdl:"), "the refusal names the key's place\n{log}");
    assert!(session.exited().is_none(), "{log}");
}

/// How many `xdg_toplevel.configure` events a client's `WAYLAND_DEBUG` log holds after `from` bytes, and the last one's size.
fn configures(log: &str, from: usize) -> (usize, Option<(f64, f64)>) {
    let mut count = 0;
    let mut last = None;
    for line in log.get(from..).unwrap_or_default().lines() {
        // A received event has no arrow; a request the client sends has `->`.
        let Some(at) = line.find("xdg_toplevel#").or_else(|| line.find("xdg_toplevel@")) else {
            continue;
        };
        if line.contains("->") {
            continue;
        }
        let Some(args) = line[at..].split_once(".configure(") else {
            continue;
        };
        let numbers: Vec<f64> = args
            .1
            .split(',')
            .take(2)
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        if let [width, height] = numbers[..] {
            count += 1;
            last = Some((width, height));
        }
    }
    (count, last)
}

/// Maximises and restores the window of `app` (its client started as `program`, logging its Wayland messages) with the motion on,
/// and checks that each motion ends on its target, rectangle and last configure alike. Returns the configures each motion sent.
fn measure(session: &mut Gnoblin, program: &str, app: &str) -> [usize; 2] {
    // A new window is placed, then fitted inside the work area: read where it floats only once it is inside, below the bar.
    let inside = filled(session, app, 1.0);
    session.wait_for(&format!("{app} is inside the work area"), |session| {
        rect_of(session, app).is_some_and(|rect| rect.2 > 0.0 && rect.0 >= inside.0 && rect.1 >= inside.1)
    });
    let (floating, _) = settled(session, app, &format!("{app} is placed"));
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(middle(floating).0, middle(floating).1);
    pointer.click(BUTTON_LEFT);
    std::thread::sleep(Duration::from_millis(300));
    let mut counts = [0; 2];
    for (at, (key, maximised)) in [(KEY_UP, true), (KEY_DOWN, false)].into_iter().enumerate() {
        let from = client_log(session, program).len();
        keys.super_plus(key);
        let rect = wait_state(session, app, maximised, &format!("{app} ends its motion"));
        // The compositor sends every step at once, but a loaded client reads its events late: its log shows the configures it
        // has read so far. Wait until it has read the one of the target, then count.
        session.wait_for(&format!("{program} has read the configure of {rect:?}"), |session| {
            configures(&client_log(session, program), from).1 == Some((rect.2, rect.3))
        });
        let (count, last) = configures(&client_log(session, program), from);
        eprintln!(
            "MEASURE {program} {}: {count} configures in one motion, the last {last:?}, the window at {rect:?}",
            if maximised { "maximise" } else { "restore" }
        );
        if maximised {
            assert_eq!(rect, filled(session, app, 1.0), "{program} fills the area");
        } else {
            assert_eq!(rect, floating, "{program} floats where it did");
        }
        assert_eq!(last, Some((rect.2, rect.3)), "{program}'s last configure is the target");
        // The compositor asks for the size the motion ends at, once; a client may be configured again for its own states.
        assert!(
            (1..=3).contains(&count),
            "{program} is asked the final size at once, not through the motion: {count} configures"
        );
        counts[at] = count;
    }
    counts
}

#[test]
fn foot_and_a_gtk_window_end_the_motion_on_the_target_and_are_asked_the_final_size_at_once() {
    // gnoblin-wt6q, with real clients: foot under the frame `window-frames` draws, and gtk4-demo with its own header bar. Each
    // motion configures the client with the size it ends at, at once and not through the sizes on the way, and its last configure and the
    // window's rectangle are the target exactly. The counts are what each client got.
    if !installed("foot") || !installed("gtk4-demo") || !installed("dbus-run-session") {
        eprintln!("skipping: foot, gtk4-demo or dbus-run-session is not on PATH");
        return;
    }
    let (_prefix, mut session, _bars) = barred(1.0, MOTION);
    let debug = [("WAYLAND_DEBUG", "client")];
    let foot = run(
        &session,
        "foot",
        &["-c", "/dev/null", "-a", "footglide", "-W", "70x20", "sleep", "600"],
        &debug,
    );
    let foot_counts = measure(&mut session, "foot", "footglide");
    drop(foot);
    let (_gtk, _) = gtk_window(&mut session, &debug);
    let gtk_counts = measure(&mut session, "gtk4-demo", GTK);
    eprintln!("MEASURE configures per motion (maximise, restore): foot {foot_counts:?}, gtk4-demo {gtk_counts:?}");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn foot_with_the_frames_titlebar_maximises_and_restores_every_way_with_and_without_the_motion() {
    // foot under the titlebar of `window-frames`: its double click, its maximise and restore buttons, the window menu's Restore,
    // the keys, and a drag of the maximised window's titlebar, which takes it out at its size under the pointer at once. The same
    // again with the motion on.
    if !installed("foot") {
        eprintln!("skipping: foot is not on PATH");
        return;
    }
    let (_prefix, mut session, _bars) = barred(1.0, STILL);
    let _foot = run(
        &session,
        "foot",
        &["-c", "/dev/null", "-a", "footways", "-W", "70x20", "sleep", "600"],
        &[],
    );
    let app = "footways";
    // Read where foot floats only once it has been fitted inside the work area, below the bar.
    let inside = filled(&session, app, 1.0);
    session.wait_for("foot is inside the work area", |session| {
        rect_of(session, app).is_some_and(|rect| rect.2 > 0.0 && rect.0 >= inside.0 && rect.1 >= inside.1)
    });
    let (mut floating, _) = settled(&mut session, app, "foot is placed");
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let full = filled(&session, app, 1.0);
    for motion in [false, true] {
        if motion {
            save_over(&session.home().config().join("config.kdl"), &config(1.0, MOTION));
            std::thread::sleep(Duration::from_millis(700));
        }
        let what = |way: &str| format!("{way} ({})", if motion { "with the motion" } else { "at once" });
        let bar_of = |session: &Gnoblin| {
            let (x, y) = titlebar_of(session, app).expect("the titlebar");
            (x as u32 + 80, y as u32)
        };

        double_click(&mut pointer, bar_of(&session));
        assert_eq!(
            wait_state(&mut session, app, true, &what("the double click maximises")),
            full
        );
        double_click(&mut pointer, bar_of(&session));
        assert_eq!(
            wait_state(&mut session, app, false, &what("the double click restores")),
            floating
        );

        let (_, button) = button_of(&session, app, "window-maximize-symbolic").expect("the maximise button");
        pointer.move_to(middle(button).0, middle(button).1);
        pointer.click(BUTTON_LEFT);
        assert_eq!(
            wait_state(&mut session, app, true, &what("the maximise button maximises")),
            full
        );
        let mut restore = None;
        session.wait_for("the maximise button is the restore button now", |session| {
            restore = button_of(session, app, "window-restore-symbolic");
            restore.is_some()
        });
        let (_, button) = restore.expect("the restore button");
        pointer.move_to(middle(button).0, middle(button).1);
        pointer.click(BUTTON_LEFT);
        assert_eq!(
            wait_state(&mut session, app, false, &what("the restore button restores")),
            floating
        );

        keys.super_plus(KEY_UP);
        assert_eq!(wait_state(&mut session, app, true, &what("Super+Up maximises")), full);
        keys.alt_plus(KEY_SPACE);
        choose(&mut session, &mut pointer, "Restore");
        assert_eq!(
            wait_state(&mut session, app, false, &what("the menu's Restore restores")),
            floating
        );

        // A drag of the maximised window's titlebar: its size back at once, under the pointer, then moved by the drag.
        keys.super_plus(KEY_UP);
        wait_state(&mut session, app, true, &what("Super+Up maximises again"));
        let press = bar_of(&session);
        pointer.move_to(press.0, press.1);
        pointer.button(BUTTON_LEFT, true);
        for step in 1..=10 {
            pointer.move_to(press.0 + step * 6, press.1 + step * 12);
            std::thread::sleep(Duration::from_millis(20));
        }
        pointer.button(BUTTON_LEFT, false);
        let dragged = wait_state(&mut session, app, false, &what("the titlebar drag restores"));
        assert_eq!((dragged.2, dragged.3), (floating.2, floating.3), "{dragged:?}");
        // It floats where the drag left it from now on.
        keys.super_plus(KEY_UP);
        wait_state(&mut session, app, true, &what("Super+Up maximises a third time"));
        keys.super_plus(KEY_DOWN);
        assert_eq!(
            wait_state(&mut session, app, false, &what("Super+Down restores")),
            dragged
        );
        floating = dragged;
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Presses the left button at `press`, drags the pointer `by` in ten steps (a toolkit asks to move its window once the pointer has gone
/// past its own threshold), waits up to ten seconds for `moving` while the button is held, and lets go. Answers whether `moving` held.
fn drag_header(
    session: &mut Gnoblin,
    pointer: &mut Pointer,
    press: (u32, u32),
    by: (i32, i32),
    mut moving: impl FnMut(&Gnoblin) -> bool,
) -> bool {
    pointer.move_to(press.0, press.1);
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        let along = |origin: u32, total: i32| (i64::from(origin) + i64::from(total) * step / 10) as u32;
        pointer.move_to(along(press.0, by.0), along(press.1, by.1));
        std::thread::sleep(Duration::from_millis(30));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut held = moving(session);
    while !held && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        held = moving(session);
    }
    pointer.button(BUTTON_LEFT, false);
    held
}

/// Where a maximised window at `at` taken at `press` floats at `size`, before the drag moves it: the press holds it at the same share of
/// its width, at whole pixels, with its top where it was.
fn floated_under(at: Rect4, press: (u32, u32), size: (f64, f64)) -> (f64, f64) {
    let share = ((f64::from(press.0) - at.0) / at.2).clamp(0.0, 1.0);
    ((f64::from(press.0) - share * size.0).round(), at.1)
}

/// What a client's `WAYLAND_DEBUG` log after `from` bytes says of its first `xdg_toplevel.move`: how many pointer motions it heard
/// between the last button press before the request and the request, and how far the last of them was from where the pointer was at
/// the press, in surface pixels. `None` when it asked for no move.
fn move_after_press(log: &str, from: usize) -> Option<(usize, f64)> {
    let lines: Vec<&str> = log.get(from..).unwrap_or_default().lines().collect();
    let asked = lines
        .iter()
        .position(|line| line.contains("-> xdg_toplevel") && line.contains(".move("))?;
    let pressed = lines[..asked].iter().rposition(|line| {
        !line.contains("->")
            && line.contains("wl_pointer")
            && line.contains(".button(")
            && line.trim_end().ends_with(", 1)")
    })?;
    let place = |line: &str| -> Option<(f64, f64)> {
        let args = line.split_once(".motion(")?.1.trim_end().trim_end_matches(')');
        let numbers: Vec<f64> = args
            .split(',')
            .skip(1)
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        Some((*numbers.first()?, *numbers.get(1)?))
    };
    let motion = |line: &str| !line.contains("->") && line.contains("wl_pointer") && line.contains(".motion(");
    let at_press = lines[..pressed]
        .iter()
        .rev()
        .find(|line| motion(line))
        .and_then(|line| place(line));
    let moved: Vec<&str> = lines[pressed..asked]
        .iter()
        .copied()
        .filter(|line| motion(line))
        .collect();
    let last = moved.last().and_then(|line| place(line));
    let distance = match (at_press, last) {
        (Some(a), Some(b)) => ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt(),
        _ => 0.0,
    };
    Some((moved.len(), distance))
}

/// Waits until gtk4-demo's `WAYLAND_DEBUG` log after `from` bytes shows it has read a button release.
fn wait_read_release(session: &Gnoblin, from: usize) {
    let released = |log: &str| {
        log.get(from..).unwrap_or_default().lines().any(|line| {
            !line.contains("->")
                && line.contains("wl_pointer")
                && line.contains(".button(")
                && line.trim_end().ends_with(", 0)")
        })
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while !released(&client_log(session, "gtk4-demo")) {
        assert!(Instant::now() < deadline, "gtk4-demo never read the click's release");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether `rect` is `want` within a pixel on every side.
fn within_a_pixel(rect: Rect4, want: Rect4) -> bool {
    [(rect.0, want.0), (rect.1, want.1), (rect.2, want.2), (rect.3, want.3)]
        .iter()
        .all(|(one, other)| (one - other).abs() <= 1.0)
}

#[test]
fn a_maximised_gtk_window_dragged_by_its_header_bar_floats_under_the_pointer_and_follows() {
    // #781: gtk4-demo draws its own header bar and asks to move its window when it is dragged. Maximised, a click on its header bar
    // leaves it maximised; a drag of the header bar floats it at the size it had, under the pointer at the same share of its width, at
    // once with `maximize-motion` on too, and the window follows the pointer from there: the drag moves it down by what the pointer
    // moved. Its `WAYLAND_DEBUG` log shows that it asks for the move only after pointer motions past the press.
    if !installed("gtk4-demo") || !installed("dbus-run-session") {
        eprintln!("skipping: gtk4-demo or dbus-run-session is not on PATH");
        return;
    }
    let (_prefix, mut session, _bars) = barred(1.0, MOTION);
    let (_gtk, floating) = gtk_window(&mut session, &[("WAYLAND_DEBUG", "client")]);
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    pointer.move_to(middle(floating).0, middle(floating).1);
    pointer.click(BUTTON_LEFT);
    keys.super_plus(KEY_UP);
    let filled = wait_state(&mut session, GTK, true, "Super+Up maximises");
    // On the header bar, right of its middle, clear of its buttons.
    let press = ((filled.0 + filled.2 * 0.65) as u32, (filled.1 + 16.0) as u32);

    // A click with no motion is no move: GTK asks for none, and the window stays maximised. The click is 40 px left of where the
    // drag presses, past GTK's double-click distance: GTK times a double click by when it reads the presses, not by their event
    // times, so a client busy drawing that reads the click and the drag's press together takes them for a double click on its
    // header bar (the titlebar's double-click action, not a move). The click is judged once GTK has read it.
    let from = client_log(&session, "gtk4-demo").len();
    pointer.move_to(press.0 - 40, press.1);
    pointer.click(BUTTON_LEFT);
    wait_read_release(&session, from);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        move_after_press(&client_log(&session, "gtk4-demo"), from),
        None,
        "a click on the header bar asks for no move"
    );
    assert_eq!(
        wait_state(&mut session, GTK, true, "the click leaves the window maximised"),
        filled
    );

    let from = client_log(&session, "gtk4-demo").len();
    let by = (0, 60);
    let (x, y) = floated_under(filled, press, (floating.2, floating.3));
    let want = (x, y + f64::from(by.1), floating.2, floating.3);
    let followed = drag_header(&mut session, &mut pointer, press, by, |session| {
        !flag_of(&session.ipc(), GTK, "maximised")
            && rect_of(session, GTK).is_some_and(|rect| (rect.2, rect.3) == (floating.2, floating.3) && rect.1 > y)
    });
    assert!(
        followed,
        "the window follows the pointer while the button is held: {:?}",
        rect_of(&session, GTK)
    );
    let dropped = wait_state(&mut session, GTK, false, "the drag floats the window");
    // GTK asks for the move only once the pointer has gone past its drag threshold from the press, so a move request is always a
    // drag the user started.
    let asked = move_after_press(&client_log(&session, "gtk4-demo"), from);
    eprintln!("MEASURE gtk4-demo asked to move after (motions, pixels from the press): {asked:?}");
    assert!(
        asked.is_some_and(|(motions, distance)| motions > 0 && distance > 0.0),
        "GTK asks to move after the pointer moved, not on the press: {asked:?}"
    );
    assert!(
        within_a_pixel(dropped, want),
        "the window floats at its size under the pointer, moved by the drag: {dropped:?}, want {want:?}"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_maximised_firefox_window_clicked_on_its_titlebar_stays_maximised_and_dragged_floats() {
    // #781 with Firefox, which draws its own titlebar with the tabs in it. A click on the empty titlebar beside the tab leaves the
    // maximised window maximised and asks for no move; a drag of it asks for the move only after the pointer has moved, floats the
    // window under the pointer and moves it with the pointer.
    if !installed("firefox-esr") || !installed("dbus-run-session") {
        eprintln!("skipping: firefox-esr or dbus-run-session is not on PATH");
        return;
    }
    let (_prefix, mut session, _bars) = barred(1.0, "");
    let profile = session.home().root().join("firefox-profile");
    std::fs::create_dir_all(&profile).expect("a profile");
    std::fs::write(
        profile.join("user.js"),
        "user_pref(\"browser.tabs.inTitlebar\", 1);\n\
         user_pref(\"browser.aboutwelcome.enabled\", false);\n\
         user_pref(\"browser.startup.homepage_override.mstone\", \"ignore\");\n\
         user_pref(\"datareporting.policy.dataSubmissionEnabled\", false);\n\
         user_pref(\"toolkit.telemetry.reportingpolicy.firstRun\", false);\n",
    )
    .expect("the profile's prefs");
    let profile = profile.display().to_string();
    let _firefox = run(
        &session,
        "firefox-esr",
        &["--no-remote", "--new-instance", "--profile", &profile, "about:blank"],
        &[("MOZ_ENABLE_WAYLAND", "1"), ("WAYLAND_DEBUG", "client")],
    );
    let app = "firefox-esr";
    let deadline = Instant::now() + Duration::from_secs(90);
    while rect_of(&session, app).is_none_or(|rect| rect.2 <= 0.0) {
        assert!(Instant::now() < deadline, "Firefox never opened a window");
        std::thread::sleep(Duration::from_millis(200));
    }
    let (floating, maximised) = settled(&mut session, app, "Firefox's window holds its place");
    let mut keys = Typist::connect(&session.wayland());
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let floating = if maximised {
        keys.super_plus(KEY_DOWN);
        wait_state(&mut session, app, false, "Super+Down restores Firefox")
    } else {
        floating
    };
    pointer.move_to(middle(floating).0, middle(floating).1);
    pointer.click(BUTTON_LEFT);
    keys.super_plus(KEY_UP);
    let filled = wait_state(&mut session, app, true, "Super+Up maximises Firefox");
    // The empty titlebar right of the one tab, clear of the window buttons at the right end.
    let press = ((filled.0 + filled.2 * 0.6) as u32, (filled.1 + 14.0) as u32);

    let from = client_log(&session, "firefox-esr").len();
    pointer.move_to(press.0, press.1);
    pointer.click(BUTTON_LEFT);
    std::thread::sleep(Duration::from_millis(800));
    let clicked = move_after_press(&client_log(&session, "firefox-esr"), from);
    eprintln!("MEASURE firefox-esr asked to move on a click (motions, pixels from the press): {clicked:?}");
    assert_eq!(clicked, None, "a click on the titlebar asks for no move");
    assert_eq!(
        wait_state(&mut session, app, true, "the click leaves Firefox maximised"),
        filled,
        "a click on the titlebar leaves Firefox maximised"
    );

    let from = client_log(&session, "firefox-esr").len();
    // To the left: Firefox comes back as tall as the work area, so the area holds it from moving down, and it follows the pointer across.
    let by = (-40, 0);
    let share = (f64::from(press.0) - filled.0) / filled.2;
    let followed = drag_header(&mut session, &mut pointer, press, by, |session| {
        !flag_of(&session.ipc(), app, "maximised")
            && rect_of(session, app).is_some_and(|rect| {
                let under = (f64::from(press.0) - share * rect.2).round() + f64::from(by.0);
                rect.2 < filled.2 && (rect.0 - under).abs() <= 1.0
            })
    });
    let asked = move_after_press(&client_log(&session, "firefox-esr"), from);
    eprintln!(
        "MEASURE firefox-esr asked to move after (motions, pixels from the press): {asked:?}; followed {followed}, now {:?} maximised {}",
        rect_of(&session, app),
        flag_of(&session.ipc(), app, "maximised")
    );
    assert!(
        followed,
        "Firefox floats under the pointer and follows it while the button is held"
    );
    assert!(
        asked.is_some_and(|(motions, distance)| motions > 0 && distance > 0.0),
        "Firefox asks to move after the pointer moved, not on the press: {asked:?}"
    );
    let dropped = wait_state(&mut session, app, false, "the drag floats Firefox");
    // Its size is the one it floated at, or smaller when that covers most of the work area, and never longer than the area.
    let room = area(1.0);
    assert!(
        dropped.2 <= floating.2
            && dropped.3 <= floating.3
            && dropped.2 < filled.2
            && dropped.2 <= room.2
            && dropped.3 <= room.3,
        "Firefox floats at its size or smaller, inside the area's size: {dropped:?}, floated at {floating:?}, area {room:?}"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}
