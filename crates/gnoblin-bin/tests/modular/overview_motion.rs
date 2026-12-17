//! The `overview` plugin's motion as a person sees it: every frame the session draws is copied while a window that asks for the
//! desktop's titlebar and paints one colour flies to its card and back, and the tree is read while Super is tapped quickly.
//!
//! - On its card the window keeps its frame: the titlebar `window-frames` draws over it is in the picture, scaled with it.
//! - The window is drawn once in every frame: while its view is shown the window is hidden in its own place, and it is back
//!   there in the frame the view goes, so no frame shows two of it and none shows none.
//! - Quick taps of Super end with the overview open after an odd number and closed after an even one, with one view of each
//!   window at any moment, and nothing of the overview left after it closes: no node, no grab, no hidden window.
//! - A tap of Super or Escape part way through the opening turns the windows back from where they are: no frame jumps, and the
//!   window ends exactly where it was.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::support::frames::{CellClient, FrameRecorder, Shot};
use crate::support::native_plugin::{Gnoblin, Typist};
use crate::support::{flag_of, snapshot};

use super::desktop_windows::{SCREEN, shows, titlebar_of, wait_focused, window_of};
use super::switcher_overview::{
    KEY_ESCAPE, KEY_LEFTMETA, OVERVIEW, begin, has_view, hidden, source, wait_overview_gone,
};

/// The colour the test's windows paint, and the second window's.
const PAINT: u32 = 0xff20_c040;
const OTHER_PAINT: u32 = 0xffc0_4020;
/// [`PAINT`] as red, green and blue.
const GREEN: [u8; 3] = [0x20, 0xc0, 0x40];
/// The fills of the titlebar `window-frames` draws, with the keyboard and without (`plugins/window-frames/src/lib.rs`).
const BARS: [[u8; 3]; 2] = [[0x41, 0x45, 0x59], [0x23, 0x26, 0x34]];
/// The titlebar's height on the desktop (`plugins/window-frames/src/look.rs`).
const BAR_HEIGHT: f64 = 28.0;
/// The size the test's windows map at.
const SIZE: (i32, i32) = (400, 300);
/// Longer than any opening or closing: the overview's 0.25 s, with room for a loaded machine.
const SETTLE: Duration = Duration::from_millis(900);

/// What a frame shows of the painted window, from every [`STEP`]th pixel of every [`STEP`]th row: a whole frame read pixel by
/// pixel takes the recorder longer than the session takes to draw the next.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Seen {
    /// Pixels read of exactly the window's colour.
    painted: u32,
    /// Pixels read green enough to be the window, though faded over the overview's backdrop.
    tinted: u32,
    /// The rectangle round the tinted pixels read: left, top, right and bottom, inclusive.
    bounds: Option<[i32; 4]>,
}

/// How far apart the pixels [`see`] reads are, across and down.
const STEP: usize = 4;

/// The colour at a point of a frame as red, green and blue.
fn rgb(shot: &Shot<'_>, x: i32, y: i32) -> Option<[u8; 3]> {
    let pixel = shot.pixel(x, y)?;
    Some([(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8])
}

/// Whether two colours are within `by` of each other in every channel.
fn near(a: [u8; 3], b: [u8; 3], by: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= by)
}

/// Whether a colour is the window's green, alone or blended with the overview's dark backdrop over it or under it. No colour
/// the overview or the titlebar draws is this green.
fn tinted(colour: [u8; 3]) -> bool {
    let [red, green, blue] = colour.map(i16::from);
    green >= red + 24 && green >= blue + 12
}

/// What `shot` shows of the painted window.
fn see(shot: &Shot<'_>) -> Seen {
    let mut seen = Seen::default();
    for y in (0..SCREEN.1 as i32).step_by(STEP) {
        for x in (0..SCREEN.0 as i32).step_by(STEP) {
            let Some(colour) = rgb(shot, x, y) else {
                continue;
            };
            if !tinted(colour) {
                continue;
            }
            seen.tinted += 1;
            if near(colour, GREEN, 6) {
                seen.painted += 1;
            }
            let [left, top, right, bottom] = seen.bounds.get_or_insert([x, y, x, y]);
            *left = (*left).min(x);
            *top = (*top).min(y);
            *right = (*right).max(x);
            *bottom = (*bottom).max(y);
        }
    }
    seen
}

/// What the frame on screen now shows of the painted window.
fn still(session: &Gnoblin) -> Seen {
    let recorder = FrameRecorder::start(&session.wayland(), see);
    recorder.finish().into_iter().next().expect("the first frame is copied")
}

/// Maps a window of `app` from a client that asks for the desktop's titlebar and paints `colour`, and waits until it is placed
/// with its titlebar and its rectangle holds for 300 ms.
fn framed(session: &mut Gnoblin, app: &str, colour: u32) -> CellClient {
    let client = CellClient::map(&session.wayland(), app, (1, 1), SIZE, colour);
    let mut held: Option<((f64, f64, f64, f64), Instant)> = None;
    session.wait_for(&format!("{app} is placed with its titlebar"), |session| {
        let Some(window) = window_of(session, app).filter(|window| window.width > 0.0) else {
            return false;
        };
        let rect = (window.x, window.y, window.width, window.height);
        let since = match held {
            Some((before, since)) if before == rect => since,
            _ => Instant::now(),
        };
        held = Some((rect, since));
        since.elapsed() >= Duration::from_millis(300)
            && (window.x, window.y) != (0.0, 0.0)
            && titlebar_of(session, app).is_some()
    });
    client
}

/// The scope of the input grab a plugin holds, as the seat publishes it: empty for none.
fn grabbed(session: &Gnoblin) -> String {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "seat")
        .flat_map(|node| node.props)
        .find(|prop| prop.key == "grabbed")
        .map(|prop| prop.value_text)
        .unwrap_or_default()
}

/// How many nodes of each class the tree holds.
fn census(session: &Gnoblin) -> BTreeMap<String, usize> {
    let mut classes = BTreeMap::new();
    for node in snapshot(&session.ipc()) {
        *classes.entry(node.class).or_insert(0) += 1;
    }
    classes
}

/// The most views of one window, and the most overview backdrops, any read of the tree held while it watched.
struct Watch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<(usize, usize, usize)>>,
}

impl Watch {
    /// Reads the tree of `session` again and again, on a thread of its own, until [`Watch::finish`].
    fn start(session: &Gnoblin) -> Self {
        let ipc = session.ipc();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let (mut views, mut backdrops, mut reads) = (0, 0, 0);
            while !stopping.load(Ordering::SeqCst) {
                let nodes = snapshot(&ipc);
                let mut per_window: BTreeMap<u64, usize> = BTreeMap::new();
                for node in nodes.iter().filter(|node| node.class == "view") {
                    *per_window.entry(source(node)).or_insert(0) += 1;
                }
                views = views.max(per_window.values().copied().max().unwrap_or(0));
                let shown = nodes
                    .iter()
                    .filter(|node| {
                        node.class == "buffer"
                            && node
                                .props
                                .iter()
                                .any(|prop| prop.key == "label" && prop.value_text == OVERVIEW)
                    })
                    .count();
                backdrops = backdrops.max(shown);
                reads += 1;
            }
            (views, backdrops, reads)
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }

    /// Stops reading; the most views of one window, the most backdrops, and how many reads it made.
    fn finish(mut self) -> (usize, usize, usize) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread
            .take()
            .and_then(|thread| thread.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The runs of equal values in `frames`, for a failure message.
fn runs<T: PartialEq + std::fmt::Debug>(frames: &[T]) -> String {
    let mut text = Vec::new();
    let mut at = 0;
    while at < frames.len() {
        let mut end = at + 1;
        while end < frames.len() && frames[end] == frames[at] {
            end += 1;
        }
        text.push(format!("{:?}×{}", frames[at], end - at));
        at = end;
    }
    text.join(" ")
}

#[test]
fn a_window_on_its_card_in_the_overview_keeps_its_titlebar_scaled_with_it() {
    let (_prefix, mut session) = begin("");
    let _client = framed(&mut session, "barred", PAINT);
    let mut keys = Typist::connect(&session.wayland());
    keys.tap(KEY_LEFTMETA);
    session.wait_for("the overview shows barred", |session| has_view(session, "barred"));
    std::thread::sleep(SETTLE);

    // The window's picture on its card, and above it the rows of the titlebar's fill.
    let recorder = FrameRecorder::start(&session.wayland(), |shot| {
        let seen = see(shot);
        let Some([left, top, right, _]) = seen.bounds else {
            return (seen, 0, 0.0);
        };
        let across = (left + (right - left) * 2 / 5)..=(left + (right - left) * 13 / 20);
        let mut rows = 0;
        let mut best: f64 = 0.0;
        for y in (top - 40).max(0)..top {
            let bar = across
                .clone()
                .filter(|x| rgb(shot, *x, y).is_some_and(|colour| BARS.iter().any(|fill| near(colour, *fill, 10))))
                .count();
            let share = bar as f64 / across.clone().count() as f64;
            if share >= 0.9 {
                rows += 1;
            }
            best = best.max(share);
        }
        (seen, rows, best)
    });
    let (seen, rows, best) = recorder
        .finish()
        .into_iter()
        .next()
        .expect("a frame of the open overview");
    let [left, _, right, _] = seen.bounds.expect("the window's picture is on its card");
    let scale = f64::from(right - left + STEP as i32) / f64::from(SIZE.0);
    assert!(scale < 0.6, "the window is drawn at its card's scale: {seen:?}");
    assert!(
        best >= 0.9 && (f64::from(rows) - BAR_HEIGHT * scale).abs() <= 2.0,
        "the titlebar is over the window's picture, {} rows high at the card's scale {scale:.3}: {rows} rows of it, the best \
         row {best:.2} of the fill; {seen:?}",
        BAR_HEIGHT * scale
    );

    keys.tap(KEY_ESCAPE);
    wait_overview_gone(&mut session, "Escape closes the overview");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_window_is_drawn_once_in_every_frame_while_the_overview_opens_and_closes() {
    let (_prefix, mut session) = begin("");
    let _client = framed(&mut session, "painted", PAINT);
    wait_focused(&mut session, "painted");
    let mut keys = Typist::connect(&session.wayland());
    let before = still(&session);
    let area = before.painted;
    assert_eq!(
        area,
        (SIZE.0 as usize / STEP * (SIZE.1 as usize / STEP)) as u32,
        "the window is all on screen: {before:?}"
    );

    let start = Instant::now();
    let recorder = FrameRecorder::start(&session.wayland(), move |shot| (start.elapsed().as_millis(), see(shot)));
    keys.tap(KEY_LEFTMETA);
    session.wait_for("the overview shows painted", |session| has_view(session, "painted"));
    std::thread::sleep(SETTLE);
    let hidden_while_shown = hidden(&session, "painted");
    keys.tap(KEY_LEFTMETA);
    wait_overview_gone(&mut session, "a second tap closes the overview");
    std::thread::sleep(SETTLE);
    let timed = recorder.finish();
    let frames: Vec<Seen> = timed.iter().map(|(_, seen)| *seen).collect();

    // The picture is drawn over the backdrop, in the window's own green; a window left in its place shows through the
    // backdrop as it fades, a darker green. A frame with much of the darker green, or more green than the window has, shows
    // the window twice; one with none shows it nowhere.
    let counts: Vec<(u128, u32, u32)> = timed
        .iter()
        .map(|(at, seen)| (*at, seen.tinted, seen.tinted - seen.painted))
        .collect();
    eprintln!(
        "the window's pixels read (green, of it faded) in each of {} frames, at ms: {counts:?}",
        frames.len()
    );
    let doubled: Vec<(u128, u32, u32)> = counts
        .iter()
        .copied()
        .filter(|(_, tinted, faded)| *tinted > area + area / 50 || *faded > area / 20)
        .collect();
    let empty: Vec<u128> = counts
        .iter()
        .filter(|(_, tinted, _)| *tinted == 0)
        .map(|(at, ..)| *at)
        .collect();
    assert!(
        doubled.is_empty() && empty.is_empty(),
        "the window ({area} pixels read) is drawn once in each of {} frames: twice at {doubled:?}, not at all at {empty:?}",
        frames.len(),
    );
    assert_eq!(
        frames.last().copied(),
        Some(before),
        "the window is back in its place, whole"
    );
    assert!(
        hidden_while_shown,
        "the window is hidden in its own place while its view is shown"
    );
    assert!(
        !hidden(&session, "painted"),
        "the window is shown again once the overview has closed"
    );
    assert!(
        flag_of(&session.ipc(), "painted", "focused"),
        "the window keeps the keyboard it had before the overview"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Taps Super `count` times, `gaps` apart, while a [`Watch`] reads the tree; waits until the motion is over; and checks the
/// overview is open after an odd count and closed after an even one, with one view of each window at most at any moment.
fn spam(session: &mut Gnoblin, keys: &mut Typist, count: usize, windows: &[&str], gaps: &[u64]) {
    let watch = Watch::start(session);
    for tap in 0..count {
        keys.tap(KEY_LEFTMETA);
        std::thread::sleep(Duration::from_millis(gaps[tap % gaps.len()]));
    }
    std::thread::sleep(SETTLE);
    let (views, backdrops, reads) = watch.finish();
    assert!(
        views <= 1 && backdrops <= 1,
        "{count} taps: at most one view of a window and one backdrop at any moment; {reads} reads of the tree saw {views} views \
         of one window and {backdrops} backdrops"
    );
    let open = count % 2 == 1;
    let nodes = snapshot(&session.ipc());
    let views: Vec<u64> = nodes.iter().filter(|node| node.class == "view").map(source).collect();
    if open {
        assert!(shows(session, OVERVIEW), "{count} taps leave the overview open");
        assert_eq!(views.len(), windows.len(), "one view of each window: {views:?}");
        for app in windows {
            assert!(has_view(session, app), "the overview shows {app}");
            assert!(
                hidden(session, app),
                "{app} is hidden in its own place while its view is shown"
            );
        }
        assert_eq!(
            grabbed(session),
            "both",
            "the open overview holds the pointer and the keyboard"
        );
    } else {
        assert!(!shows(session, OVERVIEW), "{count} taps leave the overview closed");
        assert!(views.is_empty(), "no view is left: {views:?}");
    }
}

#[test]
fn quick_taps_of_super_leave_the_overview_open_or_closed_by_their_count_with_one_view_of_each_window_and_nothing_left_over()
 {
    let (_prefix, mut session) = begin("");
    let _first = framed(&mut session, "first", PAINT);
    let _second = framed(&mut session, "second", OTHER_PAINT);
    let windows = ["first", "second"];
    let mut keys = Typist::connect(&session.wayland());
    let before = census(&session);
    let gaps = [30, 80, 45, 60, 35, 75, 50, 40, 70, 55];

    spam(&mut session, &mut keys, 10, &windows, &gaps);
    assert_eq!(census(&session), before, "ten taps leave no node of the overview");
    assert_eq!(grabbed(&session), "", "ten taps leave no grab");
    for app in windows {
        assert!(!hidden(&session, app), "{app} is shown in its place");
    }

    spam(&mut session, &mut keys, 7, &windows, &gaps[3..]);
    keys.tap(KEY_ESCAPE);
    wait_overview_gone(&mut session, "Escape closes the overview the taps left open");
    std::thread::sleep(SETTLE);
    assert_eq!(
        census(&session),
        before,
        "the overview closed leaves no node of its own"
    );
    assert_eq!(grabbed(&session), "", "the overview closed leaves no grab");
    for app in windows {
        assert!(!hidden(&session, app), "{app} is shown in its place");
    }

    // Opened, then a tap during the closing turns it back, and one more closes it for good: four taps, closed.
    spam(&mut session, &mut keys, 4, &windows, &[400, 60, 60, 60]);
    assert_eq!(census(&session), before, "nothing of the overview is left");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// How far along a frame shows the window, from its own width in `still` (0) to its width on its card (`card`, 1).
fn progress(seen: &Seen, still: &Seen, card: i32) -> Option<f64> {
    let width = |seen: &Seen| seen.bounds.map(|[left, _, right, _]| right - left + 1);
    let (now, whole) = (width(seen)?, width(still)?);
    Some(f64::from(whole - now) / f64::from((whole - card).max(1)))
}

#[test]
fn turning_the_overview_back_part_way_brings_the_window_to_its_exact_place_without_a_jump() {
    let (_prefix, mut session) = begin("");
    let _client = framed(&mut session, "turned", PAINT);
    let rect = window_of(&session, "turned").map(|window| (window.x, window.y, window.width, window.height));
    let mut keys = Typist::connect(&session.wayland());
    let before = still(&session);

    // The window's width on its card, from the overview at rest.
    keys.tap(KEY_LEFTMETA);
    session.wait_for("the overview shows turned", |session| has_view(session, "turned"));
    std::thread::sleep(SETTLE);
    let card = still(&session)
        .bounds
        .map(|[left, _, right, _]| right - left + 1)
        .expect("the window's picture on its card");
    keys.tap(KEY_ESCAPE);
    wait_overview_gone(&mut session, "Escape closes the overview");
    std::thread::sleep(SETTLE);

    for (back, key) in [("a second tap of Super", KEY_LEFTMETA), ("Escape", KEY_ESCAPE)] {
        let watch = Watch::start(&session);
        let recorder = FrameRecorder::start(&session.wayland(), see);
        keys.tap(KEY_LEFTMETA);
        if key == KEY_ESCAPE {
            // Escape reaches the overview once it holds the keyboard, which it takes before its windows start to move.
            session.wait_for("the overview holds the keyboard", |session| grabbed(session) == "both");
            std::thread::sleep(Duration::from_millis(60));
        } else {
            std::thread::sleep(Duration::from_millis(110));
        }
        keys.tap(key);
        wait_overview_gone(
            &mut session,
            &format!("{back} part way through the opening closes the overview"),
        );
        std::thread::sleep(SETTLE);
        let frames = recorder.finish();
        let (views, backdrops, _) = watch.finish();
        let progress: Vec<Option<f64>> = frames
            .iter()
            .map(|seen| progress(seen, &before, card).map(|at| (at * 100.0).round() / 100.0))
            .collect();
        eprintln!(
            "{back}: how far the window was in each of {} frames: {}",
            frames.len(),
            runs(&progress)
        );
        let furthest = progress.iter().flatten().copied().fold(0.0, f64::max);
        let jumps: Vec<(usize, f64, f64)> = progress
            .windows(2)
            .enumerate()
            .filter_map(|(at, pair)| match (pair[0], pair[1]) {
                (Some(from), Some(to)) if (to - from).abs() > 0.5 => Some((at, from, to)),
                _ => None,
            })
            .collect();
        assert!(
            views <= 1 && backdrops <= 1,
            "{back}: one view and one backdrop at most, not {views} and {backdrops}"
        );
        // An unoptimised build draws a frame every 100 ms or so, and takes the key that long too: too few frames to follow
        // the window, and the key may come once it is on its card. There, only where it ends is checked.
        if frames.len() >= 40 {
            assert!(
                furthest > 0.05 && furthest < 0.95,
                "{back} came part way through the opening: the window went {furthest} of the way; every frame: {}",
                runs(&progress)
            );
            assert!(
                jumps.is_empty(),
                "{back}: the window turns back from where it is, in every frame: jumps {jumps:?}; every frame: {}",
                runs(&progress)
            );
        }
        assert!(
            progress.iter().all(Option::is_some),
            "{back}: the window is drawn in every frame: {}",
            runs(&progress)
        );
        assert_eq!(
            frames.last().copied(),
            Some(before),
            "{back}: the window is back in its place, whole"
        );
        assert_eq!(
            window_of(&session, "turned").map(|window| (window.x, window.y, window.width, window.height)),
            rect,
            "{back}: the window has not moved"
        );
        assert!(!hidden(&session, "turned"), "{back}: the window is shown in its place");
        assert_eq!(grabbed(&session), "", "{back}: no grab is left");
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The look the window rules of a desktop give every window (rounded corners, a soft shadow 8 pixels down with 28 of blur, a
/// hairline border) over a light wallpaper, where the shadow shows.
const LOOKED: &str = "wallpaper {
    colour \"#d0d0d0\"
}
window-rules {
    rule \"all\" {
        centre true
        corner-radius 12
        shadow x=0 y=8 blur=28 spread=0 colour=\"#00000066\"
        border width=1 colour=\"#ffffff1a\"
    }
}
";

/// The steepest the shadow of [`LOOKED`] fades, as a share of the colour under it, over one pixel of the window: its
/// alpha (`66` in hex, 102 of 255) falls to nothing over its blur (28 pixels) along a smoothstep, whose slope is at most
/// 1.5 over the blur, on every renderer.
const STEEPEST: f64 = 102.0 / 255.0 * 1.5 / 28.0;

/// The shadow round the painted window in one frame: the window's scale, and how dark the shadow makes three points round
/// its frame, each as a share of the brightness of a point past the shadow's reach on the same line. A share is `None`
/// where what lies under the line is not one colour (the edge of a card), which says nothing of the shadow.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Shade {
    scale: f64,
    /// 12 and 24 of the window's pixels below its bottom edge, scaled with it.
    below: Option<f64>,
    further: Option<f64>,
    /// 4 of the window's pixels above its titlebar.
    above: Option<f64>,
}

/// The brightness of a pixel: the mean of its channels.
fn brightness(shot: &Shot<'_>, x: i32, y: i32) -> Option<f64> {
    rgb(shot, x, y).map(|[red, green, blue]| (f64::from(red) + f64::from(green) + f64::from(blue)) / 3.0)
}

/// What `shot` shows of the shadow round the painted window, or `None` when the window is not in it.
fn shade(shot: &Shot<'_>) -> Option<Shade> {
    let [left, top, right, bottom] = see(shot).bounds?;
    let green = |x: i32, y: i32| rgb(shot, x, y).is_some_and(tinted);
    let (across, down) = ((left + right) / 2, (top + bottom) / 2);
    // The window's exact edges, from its middle outwards.
    let edge = |step: (i32, i32)| {
        let (mut x, mut y) = (across, down);
        while green(x + step.0, y + step.1) {
            (x, y) = (x + step.0, y + step.1);
        }
        (x, y)
    };
    let (first, last, lowest, highest) = (edge((-1, 0)).0, edge((1, 0)).0, edge((0, 1)).1, edge((0, -1)).1);
    let scale = f64::from(last - first + 1) / f64::from(SIZE.0);
    let at = |pixels: f64| (pixels * scale).round() as i32;
    // The share of the point `near` window pixels past `edge` in `direction`, against one past the shadow's reach (36
    // below the frame, 20 above it), when what lies under the line through them is one colour. Then each pixel of the
    // line on the way out is as bright as the one before or brighter, by no more than twice what the shadow fades over
    // a pixel at this scale ([`STEEPEST`]), give or take two levels of rounding; past the reach the line is flat. A
    // picture that flies over the edge of a card has the card's border or the backdrop under part of the line, which
    // steps it darker or brighter: that says nothing of the shadow.
    let share = |edge: i32, direction: i32, near: f64| {
        let row = |pixels: f64| edge + direction * (1 + at(pixels));
        let point = |pixels: f64| brightness(shot, across, row(pixels));
        let (near_point, beyond, further) = (point(near)?, point(48.0)?, point(56.0)?);
        let line = (0..=direction * (row(56.0) - row(near)))
            .map(|step| brightness(shot, across, row(near) + direction * step))
            .collect::<Option<Vec<f64>>>()?;
        let rise = 2.0 * STEEPEST / scale * beyond + 2.0;
        let one_colour = line.windows(2).all(|pair| (-2.0..=rise).contains(&(pair[1] - pair[0])));
        ((beyond - further).abs() <= 4.0 && beyond > 0.0 && one_colour).then(|| near_point / beyond)
    };
    let bar_top = highest - at(BAR_HEIGHT);
    Some(Shade {
        scale,
        below: share(lowest, 1, 12.0),
        further: share(lowest, 1, 24.0),
        above: share(bar_top, -1, 4.0),
    })
}

/// The pixels of a rectangle of the frame, row by row.
fn region(shot: &Shot<'_>, (x, y, width, height): (i32, i32, i32, i32)) -> Vec<u32> {
    (y..y + height)
        .flat_map(|row| (x..x + width).map(move |column| (column, row)))
        .map(|(column, row)| shot.pixel(column, row).unwrap_or(0))
        .collect()
}

#[test]
fn the_shadow_of_a_window_in_the_overview_is_its_own_scaled_with_it_opening_and_closing() {
    let (_prefix, mut session) = begin(LOOKED);
    let _client = framed(&mut session, "shaded", PAINT);
    let window = window_of(&session, "shaded").expect("the window");
    // The window's frame and the shadow round it: 28 of blur past the titlebar and the sides, 36 below.
    let around = (
        window.x as i32 - 32,
        window.y as i32 - BAR_HEIGHT as i32 - 32,
        SIZE.0 + 64,
        SIZE.1 + BAR_HEIGHT as i32 + 72,
    );
    let rest = FrameRecorder::start(&session.wayland(), move |shot| (shade(shot), region(shot, around)))
        .finish()
        .into_iter()
        .next()
        .expect("a frame of the window at rest");
    let at_rest = rest.0.expect("the window on its workspace");
    let (Some(below), Some(further), Some(above)) = (at_rest.below, at_rest.further, at_rest.above) else {
        panic!("the wallpaper round the window is one colour: {at_rest:?}");
    };
    assert!(
        below < 0.8 && below < further && further < 0.95 && above < 0.9 && (at_rest.scale - 1.0).abs() < 0.01,
        "the window has its shadow below it and above its titlebar: {at_rest:?}"
    );
    // A frame shows the window's own shadow when each point it reads is as dark as on the window at rest.
    let off = |shade: &Shade| {
        [(shade.below, below), (shade.further, further), (shade.above, above)]
            .iter()
            .any(|(seen, wanted)| seen.is_some_and(|seen| (seen - wanted).abs() > 0.12))
    };

    let start = Instant::now();
    let recorder = FrameRecorder::start(&session.wayland(), move |shot| {
        (start.elapsed().as_millis(), shade(shot))
    });
    let mut keys = Typist::connect(&session.wayland());
    keys.tap(KEY_LEFTMETA);
    session.wait_for("the overview shows shaded", |session| has_view(session, "shaded"));
    std::thread::sleep(SETTLE);
    let on_card = still_shade(&session);
    keys.tap(KEY_LEFTMETA);
    wait_overview_gone(&mut session, "a second tap closes the overview");
    std::thread::sleep(SETTLE);
    let frames = recorder.finish();

    let carded = on_card.expect("the window's picture on its card");
    assert!(carded.scale < 0.6, "the picture is at its card's scale: {carded:?}");
    assert!(
        carded.below.is_some() && carded.further.is_some() && carded.above.is_some() && !off(&carded),
        "on its card the picture has the window's shadow, scaled with it: {carded:?}, at rest {at_rest:?}"
    );
    let wrong: Vec<(u128, Shade)> = frames
        .iter()
        .filter_map(|(at, shade)| shade.filter(|shade| off(shade)).map(|shade| (*at, shade)))
        .collect();
    let read = frames
        .iter()
        .filter(|(_, shade)| shade.is_some_and(|shade| shade.below.is_some() || shade.above.is_some()))
        .count();
    eprintln!("the shadow read in {read} of {} frames: {frames:?}", frames.len());
    assert!(
        wrong.is_empty(),
        "every frame of the motion shows the window's shadow, scaled with it, as at rest {at_rest:?}: not at {wrong:?}"
    );
    let back = FrameRecorder::start(&session.wayland(), move |shot| region(shot, around))
        .finish()
        .into_iter()
        .next()
        .expect("a frame after the overview");
    let changed = back.iter().zip(&rest.1).filter(|(now, before)| now != before).count();
    assert_eq!(changed, 0, "the window and its shadow are back exactly as they were");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// What the frame on screen now shows of the shadow round the painted window.
fn still_shade(session: &Gnoblin) -> Option<Shade> {
    FrameRecorder::start(&session.wayland(), shade)
        .finish()
        .into_iter()
        .next()
        .flatten()
}
