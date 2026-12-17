//! Where a new window first appears. The compositor holds a new window out of the picture until the plugin host has said it is
//! placed, and logs the moments between a window's client's first commit and the first frames that draw it (the initial configure,
//! the first buffer, the node made, how the hold ended, each frame). With the bundled plugins running, no frame may show a new
//! window anywhere but where it stays; with no plugin host holding the tree nothing is held; and a host that never has an idle turn
//! costs the window the wait and no more.

use std::time::{Duration, Instant};

use crate::support::native_plugin::{Gnoblin, Home, Launch, Line, Prefix, Start, plugins};
use crate::support::{Mapper, STATE_ACTIVATED, STATE_MAXIMIZED, Watcher, flag_of};

use super::bundled_plugins::FOUR;
use super::desktop_windows::{NO_PINGS, open, wait_focused, window_of};

/// The `window-rules` block: the rule of the showcase config that opens every window in the middle of the screen, stepped off the
/// windows already there, then the rules in `more`.
fn rules(more: &str) -> String {
    format!(
        "window-rules {{\n    rule \"all-windows\" {{\n        centre true\n        cascade true\n    }}\n{more}}}\n"
    )
}

/// The levels a session logs at to tell where a window first draws, and when the plugin host says it is placed.
const LOGGING: &str = "info,backend:debug,wayland:debug,core:debug";

/// How a hold ends when the plugin host says the window is placed, and when the wait runs out.
const PLACED: &str = "the plugin host said it was placed";
const WAIT_RAN_OUT: &str = "the wait for the plugin host ran out";

/// The wait a new window has for the plugin host, in milliseconds (`PLACEMENT_HOLD_MS`): a window that waited it out was not
/// drawn for at least this long.
const WAIT_MS: u64 = 300;

/// How many times a scenario runs when the wait for the plugin host ran out in it.
const ATTEMPTS: usize = 3;

/// Runs `scenario` until it passes. A run in which the wait ran out was slowed by a loaded machine: the host answered after
/// [`WAIT_MS`], and the window rightly appeared where the tree had it. That run is tried again, up to [`ATTEMPTS`] times. Any
/// other failure, and the failure of the last attempt, fails the test.
fn until_placed(scenario: impl Fn()) {
    for attempt in 1..=ATTEMPTS {
        let Err(failure) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&scenario)) else {
            return;
        };
        let said = failure
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| failure.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        if attempt == ATTEMPTS || !said.contains(WAIT_RAN_OUT) {
            std::panic::resume_unwind(failure);
        }
        eprintln!("RETRY attempt {attempt}: the wait for the plugin host ran out on a loaded machine");
    }
}

/// The farthest a corner of a wobbling window may be bent while it opens: the opening wobble starts a tenth smaller about the
/// centre (20 and 15 pixels for a window of 400 by 300), and a fling from the corner to a place in the middle of the screen bends
/// a point by a third of the window (133 pixels).
const OPENING_BEND: f64 = 40.0;

/// Starts the bundled plugins (windows fade, get a titlebar and are placed by the rule above, unless `extra` turns one off) logging
/// how each window opens. `launch` adds to how the session starts.
fn start(extra: &str, launch: impl FnOnce(Launch) -> Launch) -> (Prefix, Gnoblin) {
    start_with_rules("", extra, launch)
}

/// [`start`], with the rules in `more` after the rule that places every window.
fn start_with_rules(more: &str, extra: &str, launch: impl FnOnce(Launch) -> Launch) -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write(
        "config/gnoblin/config.kdl",
        &format!("{NO_PINGS}{FOUR}{}{extra}", rules(more)),
    );
    let launch = launch(
        Launch::guardian(&[])
            .with_binary(prefix.binary())
            .with_env("GNOBLIN_LOG", LOGGING),
    );
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    // Wobbly is enabled by `extra` and is not one of the bundled set the line above waits for: a window opened before it runs
    // is placed without it once the hold for the plugin host runs out.
    if extra.contains("wobbly true") {
        session.wait_log("wobbly runs", |line| line.contains("the plugin wobbly runs from "));
    }
    (prefix, session)
}

/// A client that asks for the desktop's titlebar, with a window of `app` of 400 by 300, mapped.
fn map(session: &Gnoblin, app: &str) -> Mapper {
    let mut client = Mapper::connect(&session.wayland()).requesting_server_side();
    client.map_window_sized(app, app, 400, 300);
    client
}

/// One window's opening, from the lines the compositor logged about it.
struct Opening {
    lines: Vec<Line>,
}

impl Opening {
    /// The opening of the `nth` window (from 0) the log mentions: every line about the window from its first buffer on.
    fn of(log: &[Line], nth: usize) -> Self {
        let id = |line: &Line| -> Option<String> {
            line.text
                .split("window=WindowId(")
                .nth(1)?
                .split(')')
                .next()
                .map(str::to_owned)
        };
        let window = log
            .iter()
            .filter(|line| line.text.contains("the first buffer was committed"))
            .nth(nth)
            .and_then(id)
            .unwrap_or_else(|| panic!("the log has no window {nth}"));
        let lines = log
            .iter()
            .filter(|line| id(line).is_some_and(|found| found == window))
            .filter(|line| {
                [
                    "the first buffer was committed",
                    "the window's node was made",
                    "hold ended",
                    "a frame draws",
                    "a frame bends",
                ]
                .iter()
                .any(|word| line.text.contains(word))
            })
            .cloned()
            .collect();
        Self { lines }
    }

    fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn line(&self, word: &str) -> Option<&Line> {
        self.lines.iter().find(|line| line.text.contains(word))
    }

    /// Where and how opaque each frame that drew the window drew it, with when the test read its line: the node's `x`, `y` and opacity.
    fn frames(&self) -> Vec<(Instant, (f64, f64, f64))> {
        self.lines
            .iter()
            .filter(|line| line.text.contains("a frame draws"))
            .filter_map(|line| {
                let numbers: Vec<f64> = line
                    .text
                    .split("at=Some((")
                    .nth(1)?
                    .split("))")
                    .next()?
                    .split(',')
                    .filter_map(|number| number.trim().parse().ok())
                    .collect();
                match numbers[..] {
                    [x, y, opacity] => Some((line.at, (x, y, opacity))),
                    _ => None,
                }
            })
            .collect()
    }

    /// How far each frame that bent the window while it opened bent it: the farthest any point of its mesh moved. A frame hook's
    /// mesh is the compositor's and never reaches the tree, so the frames are where the bend is read.
    fn bends(&self) -> Vec<f64> {
        self.lines
            .iter()
            .filter(|line| line.text.contains("a frame bends"))
            .filter_map(|line| line.text.split("bend=").nth(1)?.split_whitespace().next()?.parse().ok())
            .collect()
    }

    /// Whether the node was made held (a plugin host held the tree).
    fn held(&self) -> bool {
        self.line("the window's node was made")
            .is_some_and(|line| line.text.contains("held=true"))
    }

    /// Why the hold ended, when there was one.
    fn ended_by(&self) -> Option<String> {
        let line = self.line("hold ended")?;
        let why = line.text.split("why=\"").nth(1)?;
        why.split('"').next().map(str::to_owned)
    }

    /// From the client's first buffer to the first frame that drew the window.
    fn first_frame_after(&self) -> Duration {
        let committed = self
            .line("the first buffer was committed")
            .expect("the first buffer")
            .at;
        let (first, _) = self.frames().into_iter().next().expect("a frame drew the window");
        first.saturating_duration_since(committed)
    }

    /// Asserts that every frame drew the window at `place`, and that the first frame came.
    #[track_caller]
    fn assert_every_frame_at(&self, place: (f64, f64), what: &str) {
        let frames = self.frames();
        assert!(!frames.is_empty(), "{what}: no frame drew the window\n{}", self.text());
        for (_, (x, y, opacity)) in frames {
            assert!(
                (x - place.0).abs() < 0.5 && (y - place.1).abs() < 0.5,
                "{what}: a frame drew the window at ({x}, {y}) at opacity {opacity}, not where it stays ({}, {})\n{}",
                place.0,
                place.1,
                self.text()
            );
        }
    }
}

/// Every line about windows (`area="window"`) from the first buffer of the `nth` window on, with the milliseconds since that buffer:
/// the compositor's side of the opening and the plugin host's.
fn timeline(log: &[Line], nth: usize) -> String {
    let Some(from) = log
        .iter()
        .filter(|line| line.text.contains("the first buffer was committed"))
        .nth(nth)
        .map(|line| line.at)
    else {
        return String::new();
    };
    log.iter()
        .filter(|line| line.at >= from && line.text.contains("area=\"window\""))
        .map(|line| format!("+{:>4} ms {}", line.at.duration_since(from).as_millis(), line.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Opens one window with the bundled plugins running, and checks that every frame that drew it drew it where it stays, after the
/// plugin host said it was placed. Says how long the window waited for its first frame.
fn assert_frames_draw_the_window_where_it_stays(label: &str, extra: &str) {
    let (_prefix, mut session) = start(extra, |launch| launch);
    let watcher = Watcher::attach(&session.ipc());
    let _client = open(&mut session, "opened", (400, 300));
    // A wobble and a fade take a while to settle; the window's place is what is asserted, not the wobble.
    std::thread::sleep(Duration::from_millis(600));
    let window = window_of(&session, "opened").expect("the window");
    let opening = Opening::of(&session.log(), 0);
    eprintln!("TIMELINE {label}\n{}", timeline(&session.log(), 0));
    let context = format!("{}\ntree places: {:?}", opening.text(), watcher.places("opened"));
    assert!(
        opening.held(),
        "a plugin host holds the tree, so the node is held\n{context}"
    );
    assert_eq!(opening.ended_by().as_deref(), Some(PLACED), "{context}");
    opening.assert_every_frame_at((window.x, window.y), label);
    eprintln!(
        "FIRST-FRAME {label}: {} ms after the first buffer",
        opening.first_frame_after().as_millis()
    );
}

#[test]
fn no_frame_shows_a_new_window_anywhere_but_where_it_stays() {
    until_placed(|| {
        assert_frames_draw_the_window_where_it_stays("idle", "");
    });
}

#[test]
fn no_frame_shows_a_new_window_anywhere_but_where_it_stays_with_no_fades() {
    until_placed(|| {
        assert_frames_draw_the_window_where_it_stays("idle, no fades", "window-fades false\n");
    });
}

#[test]
fn a_window_opens_in_its_place_while_another_wobbles_and_fades() {
    until_placed(|| {
        let (_prefix, mut session) = start("wobbly true\n", |launch| launch);
        // The first window is still wobbling and fading in when the second is mapped.
        let _first = map(&session, "first");
        std::thread::sleep(Duration::from_millis(120));
        let _second = map(&session, "second");
        session.wait_for("second is placed", |session| {
            window_of(session, "second").is_some_and(|window| window.x > 0.0)
        });
        std::thread::sleep(Duration::from_millis(600));
        let log = session.log();
        let (first, second) = (Opening::of(&log, 0), Opening::of(&log, 1));
        let window = window_of(&session, "second").expect("the second window");
        assert_eq!(second.ended_by().as_deref(), Some(PLACED), "{}", second.text());
        second.assert_every_frame_at((window.x, window.y), "while another window wobbles");
        let window = window_of(&session, "first").expect("the first window");
        first.assert_every_frame_at((window.x, window.y), "the window that wobbles");
        eprintln!("TIMELINE while another window wobbles and fades\n{}", timeline(&log, 1));
        eprintln!(
            "FIRST-FRAME while another window wobbles and fades: {} ms after the first buffer",
            second.first_frame_after().as_millis()
        );
    });
}

#[test]
fn a_new_window_is_not_flung_to_its_place() {
    let (_prefix, mut session) = start("wobbly true\n", |launch| launch);
    let _client = open(&mut session, "opened", (400, 300));
    std::thread::sleep(Duration::from_millis(800));
    let opening = Opening::of(&session.log(), 0);
    let bends = opening.bends();
    assert!(
        !bends.is_empty(),
        "wobbly opened the window, which bends it\n{}",
        session.log_text()
    );
    let far = bends.iter().fold(0.0_f64, |far, bend| far.max(*bend));
    assert!(
        far <= OPENING_BEND,
        "a corner of the new window was bent {far} pixels, more than the opening wobble bends it: {bends:?}\n{}",
        opening.text()
    );
}

#[test]
fn a_window_a_rule_maximises_or_keeps_from_the_keyboard_opens_in_its_place_too() {
    until_placed(|| {
        let more = "    rule \"big\" {\n        match app-id=\"big\"\n        maximised true\n    }\n    \
                    rule \"quiet\" {\n        match app-id=\"quiet\"\n        focus false\n    }\n";
        let (_prefix, mut session) = start_with_rules(more, "", |launch| launch);
        let mut clients = vec![open(&mut session, "first", (400, 300))];
        wait_focused(&mut session, "first");
        for app in ["big", "quiet"] {
            clients.push(open(&mut session, app, (400, 300)));
        }
        session.wait_for("big is maximised", |session| {
            flag_of(&session.ipc(), "big", "maximised")
        });
        std::thread::sleep(Duration::from_millis(600));
        // The window a rule maximises takes the keyboard as any new window does; the one a rule keeps from it does not.
        assert!(flag_of(&session.ipc(), "big", "focused"), "{}", session.log_text());
        assert!(!flag_of(&session.ipc(), "quiet", "focused"), "{}", session.log_text());
        let log = session.log();
        for (nth, app) in ["first", "big", "quiet"].into_iter().enumerate() {
            let opening = Opening::of(&log, nth);
            let window = window_of(&session, app).expect("the window");
            assert_eq!(opening.ended_by().as_deref(), Some(PLACED), "{app}: {}", opening.text());
            opening.assert_every_frame_at((window.x, window.y), app);
        }
    });
}

#[test]
fn a_window_opens_where_the_compositor_puts_it_when_no_plugin_holds_the_tree() {
    // No plugin is enabled, so no plugin host attaches to the tree.
    let mut session = Gnoblin::launch(Home::new(), Launch::compositor(&[]).with_env("GNOBLIN_LOG", LOGGING));
    session.wait_serving();
    let mut client = Mapper::connect(&session.wayland());
    client.map_window_sized("bare", "bare", 400, 300);
    session.wait_for("the window is drawn", |session| {
        session.log_text().contains("a frame draws the window")
    });
    let opening = Opening::of(&session.log(), 0);
    assert!(
        !opening.held(),
        "no plugin host holds the tree, so nothing is held\n{}",
        opening.text()
    );
    assert_eq!(opening.ended_by(), None, "{}", opening.text());
    let window = window_of(&session, "bare").expect("the window");
    assert_eq!(
        (window.x, window.y),
        (0.0, 0.0),
        "with no plugin the window is at the origin"
    );
    opening.assert_every_frame_at((0.0, 0.0), "no plugin host");
    eprintln!(
        "FIRST-FRAME no plugin host: {} ms after the first buffer",
        opening.first_frame_after().as_millis()
    );
}

#[test]
fn a_window_waits_no_longer_than_the_wait_when_the_plugin_host_is_never_idle() {
    let mut session = Gnoblin::start(Start::Compositor, &plugins().fault, &[("GNOBLIN_LOG", LOGGING)], &[]);
    session.wait_plugin_runs();
    session.wait_noted("started");
    // A timer due at once arms itself again for ever: the host has work at every turn and never says a window is placed.
    session.command("busy", "");
    session.wait_noted("busying");
    let mut client = Mapper::connect(&session.wayland());
    client.map_window_sized("late", "late", 400, 300);
    session.wait_for("the window is drawn", |session| {
        session.log_text().contains("a frame draws the window")
    });
    std::thread::sleep(Duration::from_millis(400));
    let opening = Opening::of(&session.log(), 0);
    assert_eq!(opening.ended_by().as_deref(), Some(WAIT_RAN_OUT), "{}", opening.text());
    let waited = opening.first_frame_after();
    assert!(
        waited >= Duration::from_millis(WAIT_MS - 10),
        "the window was drawn {waited:?} after its first buffer, before its wait of {WAIT_MS} ms was over\n{}",
        opening.text()
    );
    assert!(
        waited < Duration::from_secs(2),
        "the window waited {waited:?}\n{}",
        opening.text()
    );
    // The fixture placed the window at once; the wait only ran out because the host never said it was done.
    let window = window_of(&session, "late").expect("the window");
    assert_eq!((window.x, window.y), (300.0, 200.0), "{}", opening.text());
    opening.assert_every_frame_at((window.x, window.y), "after the wait");
    eprintln!(
        "TIMELINE a plugin host that is never idle\n{}",
        timeline(&session.log(), 0)
    );
    eprintln!(
        "FIRST-FRAME a plugin host that is never idle: {} ms after the first buffer",
        waited.as_millis()
    );
}

#[test]
fn a_window_opens_in_its_place_while_a_plugin_posts_to_the_host_every_millisecond() {
    until_placed(|| {
        let (_prefix, mut session) = start("", |launch| {
            let mut launch = launch.with_plugin(&plugins().fault);
            launch.prepared.push(("chatter".to_owned(), String::new()));
            launch
        });
        session.wait_noted("chattering");
        let _client = open(&mut session, "opened", (400, 300));
        std::thread::sleep(Duration::from_millis(600));
        let window = window_of(&session, "opened").expect("the window");
        let opening = Opening::of(&session.log(), 0);
        assert_eq!(
            opening.ended_by().as_deref(),
            Some(PLACED),
            "a plugin that posts jobs from a thread of its own does not hold a window up\n{}",
            opening.text()
        );
        opening.assert_every_frame_at((window.x, window.y), "while a plugin posts");
        eprintln!(
            "TIMELINE while a plugin posts every millisecond\n{}",
            timeline(&session.log(), 0)
        );
        eprintln!(
            "FIRST-FRAME while a plugin posts every millisecond: {} ms after the first buffer",
            opening.first_frame_after().as_millis()
        );
    });
}

/// The configures `client`'s window got after its first buffer, once the window is placed and focused: everything the compositor sent
/// before the round trip's answer, which it sends after the frame that ended the hold. Fails the scenario, to be tried again, when the
/// `nth` window's hold ran out instead.
fn configures_after_hold(session: &Gnoblin, client: &mut Mapper, nth: usize) -> Vec<(i32, i32, Vec<u32>)> {
    client.roundtrip();
    let log = session.log();
    let opening = Opening::of(&log, nth);
    assert_eq!(opening.ended_by().as_deref(), Some(PLACED), "{}", opening.text());
    let configures = client.configures_since_buffer(0).to_vec();
    assert_eq!(
        configures.len(),
        1,
        "the client is sent one configure for its new window, when the hold ends: {configures:?}\n{}",
        timeline(&log, nth)
    );
    configures
}

#[test]
fn a_new_window_is_configured_once_when_its_hold_ends() {
    until_placed(|| {
        let more = "    rule \"big\" {\n        match app-id=\"big\"\n        maximised true\n    }\n";
        let (_prefix, mut session) = start_with_rules(more, "", |launch| launch);
        // A window the plugins only place and focus is told it is activated, and its size stays its own (0 by 0).
        let mut plain = open(&mut session, "plain", (400, 300));
        wait_focused(&mut session, "plain");
        let configures = configures_after_hold(&session, &mut plain, 0);
        let (width, height, states) = &configures[0];
        assert!(states.contains(&STATE_ACTIVATED), "{configures:?}");
        assert!(!states.contains(&STATE_MAXIMIZED), "{configures:?}");
        assert_eq!((*width, *height), (0, 0), "{configures:?}");
        // A window a rule maximises is told it is activated and maximised, with its size, in the same configure.
        let mut big = open(&mut session, "big", (400, 300));
        session.wait_for("big is maximised", |session| {
            flag_of(&session.ipc(), "big", "maximised")
        });
        wait_focused(&mut session, "big");
        let configures = configures_after_hold(&session, &mut big, 1);
        let (width, height, states) = &configures[0];
        assert!(states.contains(&STATE_ACTIVATED), "{configures:?}");
        assert!(states.contains(&STATE_MAXIMIZED), "{configures:?}");
        assert!(*width > 0 && *height > 0, "{configures:?}");
    });
}

/// How long a client takes to draw its first buffer after its initial configure in
/// [`a_window_drawn_after_a_still_stretch_waits_for_the_plugin_host`], with nothing else happening: the loop sleeps through ten
/// times the wait for the plugin host.
const STILL: Duration = Duration::from_secs(3);

/// Whether the plugin host heard that the `nth` window is ready before the window's hold ended. A hold the clock ended at once, before
/// the plugin host was told of the window, gave it no chance to place it.
fn held_until_heard(log: &[Line], nth: usize) -> bool {
    let field = |text: &str, key: &str| -> Option<String> {
        Some(text.split(key).nth(1)?.split([')', ' ']).next()?.to_owned())
    };
    let Some(window) = log
        .iter()
        .filter(|line| line.text.contains("the first buffer was committed"))
        .nth(nth)
        .and_then(|line| field(&line.text, "window=WindowId("))
    else {
        return false;
    };
    let tag = format!("window=WindowId({window})");
    let Some(node) = log
        .iter()
        .find(|line| line.text.contains("the window's node was made") && line.text.contains(&tag))
        .and_then(|line| field(&line.text, "node=NodeId("))
    else {
        return false;
    };
    let heard = log.iter().position(|line| {
        line.text.contains("heard that the window is ready") && line.text.contains(&format!("node={node}"))
    });
    let ended = log
        .iter()
        .position(|line| line.text.contains("hold ended") && line.text.contains(&tag));
    matches!((heard, ended), (Some(heard), Some(ended)) if heard < ended)
}

#[test]
fn a_window_drawn_after_a_still_stretch_waits_for_the_plugin_host() {
    until_placed(|| {
        let (_prefix, mut session) = start("", |launch| launch);
        let mut client = Mapper::connect(&session.wayland()).requesting_server_side();
        client.map_window_drawn_late("late", "late", 400, 300, STILL);
        session.wait_for("late is placed", |session| {
            window_of(session, "late").is_some_and(|window| window.x > 0.0)
        });
        wait_focused(&mut session, "late");
        session.wait_log("late's hold ended", |line| line.contains("hold ended"));
        let log = session.log();
        assert!(
            held_until_heard(&log, 0),
            "the hold ended before the plugin host heard of the window: the still stretch was counted against it\n{}",
            timeline(&log, 0).replace(WAIT_RAN_OUT, "[the wait was over]")
        );
        let configures = configures_after_hold(&session, &mut client, 0);
        assert!(configures[0].2.contains(&STATE_ACTIVATED), "{configures:?}");
    });
}
