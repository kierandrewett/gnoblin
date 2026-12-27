//! What drawing frames costs the compositor, per scenario and per renderer: a measurement, not a check.
//!
//! Every test here is `#[ignore]`: `just frame-cost` (or `scripts/frame-cost.py`) runs them. Each scenario starts the shipped
//! binary with the bundled plugins on a headless output, with the renderer under test (`software`, `gles` or `vulkan`), drives it
//! the way a person does (a client that redraws a small rectangle, a titlebar drag with a virtual pointer, windows that open and
//! close, a blur behind a window, a colour matrix on), and reads three numbers over a fixed span:
//!
//! - the CPU time the compositor process used, summed over its threads from `/proc/PID/task/*/schedstat` (nanoseconds on a
//!   CPU, the plugins' threads included: they run in the compositor's process);
//! - the frames it presented, from `frame_presented_total` of the screen node;
//! - the damage of each frame, from the debug log line `a frame was drawn` (component `wayland`), which a second run of the
//!   scenario reads. The first run logs at `info`, so the CPU figure holds no logging.
//!
//! A scenario is warmed up for [`WARM_UP`] before the span, so a pipeline built on first use is not charged to it. The result is
//! one JSON line per scenario and renderer: `cpu_ms_per_frame`, `cpu_percent` (of one core), `frames`, `damage_px_per_frame`,
//! `output_px` (what a full repaint is). `GNOBLIN_FRAME_COST_OUT` names a file the lines are appended to.
//!
//! | Variable                      | Meaning                                                           | Default    |
//! | ----------------------------- | ----------------------------------------------------------------- | ---------- |
//! | `GNOBLIN_FRAME_COST_RENDERER` | `software`, `gles` or `vulkan`                                    | `software` |
//! | `GNOBLIN_FRAME_COST_SCENARIOS`| comma-separated scenario names (see [`Scenario::ALL`])            | all        |
//! | `GNOBLIN_FRAME_COST_SECONDS`  | the length of the measured span                                   | `8`        |
//! | `GNOBLIN_FRAME_COST_OUT`      | a file to append the JSON lines to                                | none       |

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::time::{Duration, Instant};

use crate::desktop_windows::{NO_PINGS, SCREEN, drag_titlebar, open, titlebar_of, window_of};
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Home, Launch, Pointer, Prefix, wait_plugin_state};
use crate::support::{Canvas, Mapper, count_changes, snapshot};

/// How long a scenario runs before its span, unmeasured.
const WARM_UP: Duration = Duration::from_millis(2500);

/// One frame at 60 Hz.
const FRAME: Duration = Duration::from_micros(16_667);

/// The size of the window a client redraws a part of.
const WINDOW: (i32, i32) = (500, 350);

/// The rectangle of its picture the client redraws on every frame: a clock or a progress bar's worth.
const REDRAWN: (i32, i32, i32, i32) = (200, 150, 48, 48);

/// What a scenario does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    /// Nothing changes: the cost of a session that draws nothing.
    Idle,
    /// A client redraws a small rectangle of its window at 60 Hz.
    Client,
    /// A window is dragged by its titlebar.
    Drag,
    /// A window is dragged by its titlebar while `wobbly` is on.
    DragWobbly,
    /// A window opens and closes over and over, which fades it in and out.
    Fade,
    /// A client redraws a small rectangle behind a window that blurs what is behind it.
    Blur,
    /// A window that blurs what is behind it is dragged over another window.
    BlurDrag,
    /// The night light's colour matrix is on while a client redraws a small rectangle.
    ColourMatrix,
    /// The night light's colour matrix is on while a window is dragged.
    ColourMatrixDrag,
}

impl Scenario {
    const ALL: [Scenario; 9] = [
        Scenario::Idle,
        Scenario::Client,
        Scenario::Drag,
        Scenario::DragWobbly,
        Scenario::Fade,
        Scenario::Blur,
        Scenario::BlurDrag,
        Scenario::ColourMatrix,
        Scenario::ColourMatrixDrag,
    ];

    fn name(self) -> &'static str {
        match self {
            Scenario::Idle => "idle",
            Scenario::Client => "client-60hz",
            Scenario::Drag => "drag",
            Scenario::DragWobbly => "drag-wobbly",
            Scenario::Fade => "fade",
            Scenario::Blur => "blur-behind-redraw",
            Scenario::BlurDrag => "blur-drag",
            Scenario::ColourMatrix => "colour-matrix-client-60hz",
            Scenario::ColourMatrixDrag => "colour-matrix-drag",
        }
    }

    /// What the scenario adds to `config.kdl`, and the plugins it needs running that are off or unconfigured by default.
    fn config(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Scenario::DragWobbly => ("wobbly true\n", &["wobbly"]),
            Scenario::Blur | Scenario::BlurDrag => (
                "blur {\n    radius 12\n    rule \"glass\" {\n        window {\n            app-id \"glass\"\n        }\n    }\n}\n",
                &["blur"],
            ),
            // Night from midnight to a minute before it, with no fade: on all day, the matrix constant.
            Scenario::ColourMatrix | Scenario::ColourMatrixDrag => (
                "night-light {\n    temperature 3400\n    from \"00:00\"\n    to \"23:59\"\n    transition 0\n}\n",
                &["night-light"],
            ),
            _ => ("", &[]),
        }
    }
}

/// What a scenario's pointer and clients do for a span.
type Run = Box<dyn FnMut(&mut Gnoblin, Duration)>;

/// Calls `tick` with the frame's number 60 times a second for `span`.
fn at_60hz(span: Duration, mut tick: impl FnMut(u64)) {
    let started = Instant::now();
    let mut frame = 0_u64;
    while started.elapsed() < span {
        tick(frame);
        frame += 1;
        let due = started + FRAME * u32::try_from(frame).unwrap_or(u32::MAX);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

/// An opaque grey over the whole of window number `window`'s picture, so what is drawn is a window and not a hole.
fn paint_opaque(client: &mut Mapper, window: usize, size: (i32, i32)) -> Canvas {
    let canvas = client.canvas(size.0, size.1);
    client.redraw(window, &canvas, (0, 0, size.0, size.1), 0x60);
    canvas
}

/// A client's redraw of [`REDRAWN`] at 60 Hz for `span`.
fn redraw_for(client: &mut Mapper, canvas: &Canvas, span: Duration, rect: (i32, i32, i32, i32)) {
    at_60hz(span, |frame| {
        let shade = 0x80_u8.wrapping_add(u8::try_from(frame % 100).unwrap_or(0).wrapping_mul(2));
        client.redraw(0, canvas, rect, shade);
    });
}

/// Drags the titlebar of `app` round a circle of 100 logical pixels, a turn in a second and a half, for `span`, with the left
/// button held, and lets go.
fn circle(session: &Gnoblin, pointer: &mut Pointer, app: &str, span: Duration) {
    let (x, y) = titlebar_of(session, app).expect("the window has a titlebar");
    pointer.move_to(x as u32, y as u32);
    pointer.button(BTN_LEFT, true);
    at_60hz(span, |frame| {
        let angle = frame as f64 / 90.0 * std::f64::consts::TAU;
        let at = (x + 100.0 * angle.sin(), y + 100.0 * (1.0 - angle.cos()));
        pointer.move_to(at.0.round() as u32, at.1.round() as u32);
    });
    pointer.button(BTN_LEFT, false);
}

/// Opens the clients of `scenario` in `session` and returns what they do for a span.
fn prepare(scenario: Scenario, session: &mut Gnoblin) -> Run {
    match scenario {
        Scenario::Idle => Box::new(|_, span| std::thread::sleep(span)),
        Scenario::Client | Scenario::ColourMatrix => {
            let mut client = open(session, "client", WINDOW);
            let canvas = paint_opaque(&mut client, 0, WINDOW);
            Box::new(move |_, span| redraw_for(&mut client, &canvas, span, REDRAWN))
        }
        Scenario::Drag | Scenario::DragWobbly | Scenario::ColourMatrixDrag => {
            let mut pointer = Pointer::connect(&session.wayland(), (SCREEN.0, SCREEN.1));
            let mut client = open(session, "mover", WINDOW);
            let _canvas = paint_opaque(&mut client, 0, WINDOW);
            // To the middle of the output, where a circle of 100 pixels stays on it.
            drag_titlebar(session, &mut pointer, "mover", (SCREEN.0 / 2, SCREEN.1 / 3));
            // Let the window settle (and the wobble die) before the circle starts.
            std::thread::sleep(Duration::from_millis(1500));
            Box::new(move |session, span| {
                let _keep = (&client, &_canvas);
                circle(session, &mut pointer, "mover", span);
            })
        }
        Scenario::Fade => {
            let mut client = Mapper::connect(&session.wayland()).requesting_server_side();
            Box::new(move |_, span| {
                let started = Instant::now();
                while started.elapsed() < span {
                    client.map_window_sized("fader", "fader", WINDOW.0, WINDOW.1);
                    let _canvas = paint_opaque(&mut client, 0, WINDOW);
                    std::thread::sleep(Duration::from_millis(250));
                    client.close_window(0);
                    std::thread::sleep(Duration::from_millis(250));
                }
            })
        }
        Scenario::Blur | Scenario::BlurDrag => {
            let mut pointer = Pointer::connect(&session.wayland(), (SCREEN.0, SCREEN.1));
            let mut backdrop = open(session, "backdrop", (700, 500));
            let canvas = paint_opaque(&mut backdrop, 0, (700, 500));
            // The window that blurs stays transparent, so the blur shows.
            let glass = open(session, "glass", (400, 300));
            let behind = window_of(session, "backdrop").expect("the backdrop");
            drag_titlebar(
                session,
                &mut pointer,
                "glass",
                ((behind.x + 250.0) as u32, (behind.y + 120.0) as u32),
            );
            std::thread::sleep(Duration::from_millis(1500));
            if scenario == Scenario::Blur {
                Box::new(move |_, span| {
                    let _keep = &glass;
                    redraw_for(&mut backdrop, &canvas, span, (300, 200, 48, 48));
                })
            } else {
                Box::new(move |session, span| {
                    let _keep = (&glass, &backdrop, &canvas);
                    circle(session, &mut pointer, "glass", span);
                })
            }
        }
    }
}

// ---- the readings ------------------------------------------------------------------------------------------------------------

/// The process id of the compositor the guardian started, from the line the guardian logs.
fn compositor_pid(session: &mut Gnoblin) -> u32 {
    let started = session.wait_log("the compositor starts", |line| {
        line.contains("[guardian] started compositor (")
    });
    started
        .text
        .rsplit_once("pid ")
        .and_then(|(_, rest)| rest.split(')').next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {:?}", started.text))
}

/// The nanoseconds process `pid`'s threads have run on a CPU, from `schedstat`; the clock ticks of `stat` when the kernel keeps
/// no schedstat.
fn cpu_ns(pid: u32) -> u64 {
    let mut total = 0_u64;
    for entry in fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let Ok(text) = fs::read_to_string(entry.path().join("schedstat")) else {
            continue;
        };
        total += text
            .split_whitespace()
            .next()
            .and_then(|nanoseconds| nanoseconds.parse::<u64>().ok())
            .unwrap_or(0);
    }
    if total > 0 {
        return total;
    }
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    // The fields after the command's closing parenthesis: state is the first, `utime` the 12th and `stime` the 13th.
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .map_or("", |(_, rest)| rest)
        .split_whitespace()
        .collect();
    let ticks = |index: usize| {
        fields
            .get(index)
            .and_then(|field| field.parse::<u64>().ok())
            .unwrap_or(0)
    };
    // USER_HZ is 100 on every Linux architecture.
    (ticks(11) + ticks(12)) * 10_000_000
}

/// The nanoseconds each kind of thread of process `pid` has run on a CPU, by the thread's name (threads that share a name are
/// added): which part of the compositor spends the time.
fn thread_cpu_ns(pid: u32) -> BTreeMap<String, u64> {
    let mut by_name = BTreeMap::new();
    for entry in fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        let nanoseconds = fs::read_to_string(entry.path().join("schedstat"))
            .ok()
            .and_then(|text| text.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0);
        *by_name.entry(name.trim().to_owned()).or_insert(0) += nanoseconds;
    }
    by_name
}

/// The `key` property of the first screen of the tree, read through `read`. The property's own type is the protocol's, which a
/// closure over its three value fields names without spelling it.
macro_rules! screen_property {
    ($session:expr, $key:expr, |$prop:ident| $read:expr) => {
        snapshot(&$session.ipc())
            .iter()
            .find(|node| node.class == "screen")
            .and_then(|node| node.props.iter().find(|prop| prop.key == $key))
            .map(|$prop| $read)
    };
}

/// How many frames the compositor has presented.
fn presented(session: &Gnoblin) -> u64 {
    screen_property!(session, "frame_presented_total", |prop| prop.value_double as u64).unwrap_or(0)
}

/// The number after `name=` in a log line.
fn field(text: &str, name: &str) -> Option<u64> {
    let start = text.find(&format!("{name}="))? + name.len() + 1;
    text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// What one run of a scenario came to.
#[derive(Clone, Default)]
struct Reading {
    /// The CPU each kind of thread of the compositor used in the span, by name.
    threads: BTreeMap<String, u64>,
    /// The values the compositor published in the span, by `class.key`; kept by the logged run.
    changes: BTreeMap<String, u64>,
    /// Summed over the logged frames: the loop's work before the frames are drawn and after them.
    before_us: u64,
    after_us: u64,
    seconds: f64,
    cpu_ns: u64,
    frames: u64,
    /// From the debug log, in the run that logs: the frames it counted, and the area and rectangles they repainted.
    logged_frames: u64,
    damage_px: u64,
    rects: u64,
    draw_us: u64,
    /// Where the draw went, summed over the frames: the host describing the frame, the renderer painting it, the rest.
    compose_us: u64,
    paint_us: u64,
    hand_over_us: u64,
    renderer: String,
}

/// Runs `scenario` on `renderer` for `span` after the warm-up, with the frame log on or off.
fn run(renderer: &str, scenario: Scenario, span: Duration, logged: bool) -> Reading {
    let (extra, plugins) = scenario.config();
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write(
        "config/gnoblin/config.kdl",
        &format!("{NO_PINGS}compositor {{\n    renderer \"{renderer}\"\n}}\n{extra}"),
    );
    let mut launch = Launch::guardian(&[]).with_binary(prefix.binary());
    if logged {
        // The frame loop logs under the compositor library's `wayland` component.
        launch = launch.with_env("GNOBLIN_LOG", "wayland:debug,backend:debug,info");
    }
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    for plugin in ["media-keys", "window-state", "window-frames", "window-fades"]
        .into_iter()
        .chain(plugins.iter().copied())
    {
        wait_plugin_state(&mut session, plugin, "running");
    }
    let pid = compositor_pid(&mut session);
    let kind = screen_property!(session, "renderer_kind", |prop| prop.value_text.clone()).unwrap_or_default();
    assert_eq!(
        kind,
        renderer,
        "the session draws with {kind:?}, not {renderer:?}\n{}",
        session.log_text()
    );
    if matches!(scenario, Scenario::ColourMatrix | Scenario::ColourMatrixDrag) {
        session.wait_for("the night light writes the colour matrix", |session| {
            screen_property!(session, "colour_matrix", |prop| prop.value_list.len()).is_some_and(|len| len == 20)
        });
    }
    let mut step = prepare(scenario, &mut session);
    step(&mut session, WARM_UP);
    // The logged run also counts what the compositor publishes in the span: each change goes to every plugin and observer.
    let counts = logged.then(|| count_changes(&session.ipc()));
    let (frames_before, cpu_before, threads_before, started) =
        (presented(&session), cpu_ns(pid), thread_cpu_ns(pid), Instant::now());
    step(&mut session, span);
    let (frames_after, cpu_after, threads_after, ended) =
        (presented(&session), cpu_ns(pid), thread_cpu_ns(pid), Instant::now());
    assert!(session.exited().is_none(), "the session ended\n{}", session.log_text());
    let mut reading = Reading {
        seconds: ended.duration_since(started).as_secs_f64(),
        cpu_ns: cpu_after.saturating_sub(cpu_before),
        frames: frames_after.saturating_sub(frames_before),
        renderer: kind,
        threads: threads_after
            .into_iter()
            .map(|(name, after)| {
                let before = threads_before.get(&name).copied().unwrap_or(0);
                (name, after.saturating_sub(before))
            })
            .collect(),
        changes: counts
            .map(|counts| counts.lock().expect("the change counts").clone())
            .unwrap_or_default(),
        ..Reading::default()
    };
    if logged {
        // The log reader stamps a line when it reads it, a moment after the compositor wrote it.
        let until = ended + Duration::from_millis(250);
        for line in session.log() {
            if line.at < started || line.at > until {
                continue;
            }
            if line.text.contains("a frame loop iteration drew") {
                reading.before_us += field(&line.text, "before_us").unwrap_or(0);
                reading.after_us += field(&line.text, "after_us").unwrap_or(0);
            } else if line.text.contains("a frame was composed, painted and handed over") {
                reading.compose_us += field(&line.text, "compose_us").unwrap_or(0);
                reading.paint_us += field(&line.text, "paint_us").unwrap_or(0);
                reading.hand_over_us += field(&line.text, "hand_over_us").unwrap_or(0);
            } else if line.text.contains("a frame was drawn") {
                reading.logged_frames += 1;
                reading.damage_px += field(&line.text, "damage_px").unwrap_or(0);
                reading.rects += field(&line.text, "rects").unwrap_or(0);
                reading.draw_us += field(&line.text, "draw_us").unwrap_or(0);
            }
        }
    }
    reading
}

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

/// Measures every scenario asked for on the renderer asked for and prints a JSON line for each.
#[test]
#[ignore = "a measurement, not a check: `just frame-cost`"]
fn frame_cost() {
    let renderer = setting("GNOBLIN_FRAME_COST_RENDERER", "software");
    let span = Duration::from_secs(
        setting("GNOBLIN_FRAME_COST_SECONDS", "8")
            .parse()
            .expect("GNOBLIN_FRAME_COST_SECONDS is a number of seconds"),
    );
    let wanted = setting("GNOBLIN_FRAME_COST_SCENARIOS", "");
    let names: Vec<&str> = wanted.split(',').filter(|name| !name.is_empty()).collect();
    for name in &names {
        assert!(
            Scenario::ALL.iter().any(|scenario| scenario.name() == *name),
            "no scenario {name}: {:?}",
            Scenario::ALL.map(Scenario::name)
        );
    }
    let output_px = u64::from(SCREEN.0) * u64::from(SCREEN.1);
    for scenario in Scenario::ALL {
        if !names.is_empty() && !names.contains(&scenario.name()) {
            continue;
        }
        // `GNOBLIN_FRAME_COST_PASSES` is `timed` or `logged` to run only that pass of the scenario, for a look at the damage
        // or the draw times without the second run; the figures of the pass that did not run are the other's.
        let passes = setting("GNOBLIN_FRAME_COST_PASSES", "both");
        let timed = (passes != "logged").then(|| run(&renderer, scenario, span, false));
        let logged = (passes != "timed").then(|| run(&renderer, scenario, span, true));
        let (timed, logged) = match (timed, logged) {
            (Some(timed), Some(logged)) => (timed, logged),
            (Some(only), None) | (None, Some(only)) => (only.clone(), only),
            (None, None) => unreachable!("one pass at least runs"),
        };
        let frames = timed.frames.max(1) as f64;
        let logged_frames = logged.logged_frames.max(1) as f64;
        // The threads that used the most CPU in the timed span, in milliseconds per frame.
        let mut threads: Vec<(&String, &u64)> = timed.threads.iter().collect();
        threads.sort_by(|a, b| b.1.cmp(a.1));
        let mut changes: Vec<(&String, &u64)> = logged.changes.iter().collect();
        changes.sort_by(|a, b| b.1.cmp(a.1));
        let changes: serde_json::Map<String, serde_json::Value> = changes
            .into_iter()
            .take(8)
            .map(|(name, count)| {
                let per_frame = (*count as f64 / logged_frames * 100.0).round() / 100.0;
                (name.clone(), serde_json::json!(per_frame))
            })
            .collect();
        let threads: serde_json::Map<String, serde_json::Value> = threads
            .into_iter()
            .take(6)
            .map(|(name, ns)| {
                (
                    name.clone(),
                    serde_json::json!((*ns as f64 / 1e4 / frames).round() / 100.0),
                )
            })
            .collect();
        let line = serde_json::json!({
            "renderer": timed.renderer,
            "scenario": scenario.name(),
            "seconds": (timed.seconds * 10.0).round() / 10.0,
            "frames": timed.frames,
            "cpu_ms": (timed.cpu_ns as f64 / 1e4).round() / 100.0,
            "cpu_ms_per_frame": (timed.cpu_ns as f64 / 1e4 / frames).round() / 100.0,
            "cpu_percent": (timed.cpu_ns as f64 / 1e9 / timed.seconds * 1000.0).round() / 10.0,
            "logged_frames": logged.logged_frames,
            "damage_px_per_frame": (logged.damage_px as f64 / logged_frames).round(),
            "damage_rects_per_frame": (logged.rects as f64 / logged_frames * 10.0).round() / 10.0,
            "draw_ms_per_frame": (logged.draw_us as f64 / logged_frames / 10.0).round() / 100.0,
            "compose_ms_per_frame": (logged.compose_us as f64 / logged_frames / 10.0).round() / 100.0,
            "paint_ms_per_frame": (logged.paint_us as f64 / logged_frames / 10.0).round() / 100.0,
            "hand_over_ms_per_frame": (logged.hand_over_us as f64 / logged_frames / 10.0).round() / 100.0,
            "before_ms_per_frame": (logged.before_us as f64 / logged_frames / 10.0).round() / 100.0,
            "after_ms_per_frame": (logged.after_us as f64 / logged_frames / 10.0).round() / 100.0,
            "threads_ms_per_frame": threads,
            "tree_changes_per_frame": changes,
            "output_px": output_px,
            // The machine's load average (1, 5 and 15 minutes) when the timed run ended: a figure taken under load says so.
            "load": fs::read_to_string("/proc/loadavg").unwrap_or_default().split_whitespace().take(3).collect::<Vec<_>>(),
        });
        println!("frame-cost {line}");
        if let Ok(path) = std::env::var("GNOBLIN_FRAME_COST_OUT") {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .expect("the output file opens");
            writeln!(file, "{line}").expect("the output file takes the line");
        }
    }
}
