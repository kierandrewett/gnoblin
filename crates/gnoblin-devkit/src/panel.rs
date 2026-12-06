//! The stats overlay: a heads-up display pinned to a corner of each output's picture, after the overlays people already
//! read every day: MangoHud and the DXVK HUD (a big number, then dense one-line label/value pairs and a frame-time
//! graph), Steam's performance overlay and the RivaTuner/MSI Afterburner OSD (a corner, a translucent dark box, values
//! tinted when they are bad), and the frame meters of Chrome's and Firefox's developer tools (a small sparkline of frame
//! times with a line at the refresh).
//!
//! It is an overlay, not a window: no title bar, no border, nothing to drag, and it takes no input. It is painted on
//! a layer of its own above the stream after the stream has taken its input, and it allocates no widget, so a press, a
//! scroll or a key over it goes to the session as if it were not there, and what is under it stays visible through its
//! translucent background. Shown and hidden with *Show stats* in the menu and Ctrl+Shift+F12; its corner (top left by
//! default) and its detail (compact or full) are chosen in the menu's *Stats layout* submenu. All three are kept in
//! `$XDG_STATE_HOME/gnoblin/devkit-panel` ([`PanelMemory`]).
//!
//! Every line is a measured or reported value of the running session, and answers a question someone looking at a
//! frame problem asks; a value that is not known is not shown (no placeholder, no "not available"):
//!
//! 1. *Is the session producing new pictures, and how often compared with the refresh?* `58 new frames/s  output
//!    60 Hz`: the frames the cast delivered in the last second (it sends one only when the output drew a new picture,
//!    so a still session sends few), and the output mode's refresh.
//! 2. *How even are the frames while it draws?* `frame time  mean  17.2 ms  p95  29.7 ms  max  47.3 ms`: worked out
//!    only over the last two seconds while frames arrive at least ten a second ([`stats::ACTIVE_RATE`]); when they do
//!    not, the last such numbers stay with how long ago they were (`(12 s ago)`), and before there were any the line is
//!    absent. A p95 over one and a half refresh periods is amber.
//! 3. *Is the viewer dropping frames?* `not shown  10 frames`: frames that arrived in that span and were replaced by a
//!    newer one before the window showed them (absent when none were).
//! 4. *Is the viewer slow to show a frame?* `show time  mean  0.87 ms  max  5.74 ms`: what putting a frame on screen
//!    took the window (an upload of shared memory, or a copy on the GPU).
//! 5. *When did the hitches happen?* (full only) a sparkline of the last [`stats::GRAPH_SPAN`] of frame intervals with a
//!    line at the refresh period.
//! 6. *Which output, at what size and scale?* The two lines every place that shows an output uses
//!    ([`gnoblin_client::display`]).
//! 7. *How do frames reach the viewer?* `cast  GPU buffers (dmabuf)` or `cast  shared memory`, from the frames the
//!    window took.
//! 8. *Who is using the CPU?* `CPU (% of one core)  devkit  17.0  compositor 105.7  session 112.6`, read from `/proc`
//!    once a second while the overlay is shown; over 80 % is amber. A session the devkit attached to has only the
//!    devkit's share.
//!
//! 9. *How long does the compositor take to draw, and does it keep pace?* (full only) `compositor draw   mean  1.25 ms
//!    max  3.50 ms`, `presented every   mean  16.7 ms  max  33.4 ms` and `missed refreshes    2  of 1200 frames`: what
//!    the session itself measured over the last half second in which the output presented frames (the IPC `output`
//!    object's `frame_*`). A still session keeps the last figures; the interval line is absent for a period without two
//!    frames drawn back to back, and all three before the output presented a frame.
//! 10. *What draws the output?* (full only) `OpenGL ES 3.2 · AMD Radeon RX 9060 XT (radeonsi, …)` and `driver  radeonsi
//!     Mesa 25.1.3`: the renderer the session reports (`renderer_*`), in the driver's own words, absent before it did.
//!
//! Compact shows lines 1 and 6; full shows all. Numbers are set in the monospace font at fixed widths, so they do not
//! jiggle.

use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use gnoblin_devkit::launch;
use gnoblin_devkit::stats::{
    self, CompositorFrames, Corner, CpuMeter, Detail, FrameHistory, PanelMemory, PanelState, RendererReport, TreeMeter,
};

use crate::style::colour;

/// How often the shown overlay is drawn again when nothing else repaints the window.
pub const REFRESH: Duration = Duration::from_millis(250);

/// How often the CPU is read while the overlay is shown.
const CPU_PERIOD: Duration = Duration::from_secs(1);

/// How often the session's processes are looked up again (a program started in it is counted from then on).
const TREE_PERIOD: Duration = Duration::from_secs(5);

/// From the picture's corner to the overlay, in points.
const INSET: f32 = 8.0;

/// Inside the overlay's background, round its text, in points.
const PADDING: f32 = 6.0;

/// The size of the new-frame count, in points.
const BIG: f32 = 20.0;

/// The size of the other text, in points.
const SMALL: f32 = 11.5;

/// The sparkline's height, in points.
const GRAPH_HEIGHT: f32 = 30.0;

/// The overlay's background: the frame's colour at 62 %.
const BACKGROUND: Color32 = Color32::from_rgba_premultiplied(28, 28, 30, 158);

/// A CPU share above this is tinted, in percent of one core.
const CPU_BAD: f64 = 80.0;

/// Numbers older than this are marked with their age, in seconds.
const STALE: Duration = Duration::from_secs(1);

/// The fixed texts of the overlay; the window's test checks the fonts have a glyph for each.
pub mod label {
    pub const NEW_FRAMES: &str = " new frames/s";
    pub const OUTPUT_HZ: &str = "  output ";
    pub const HZ: &str = " Hz";
    pub const FRAME_TIME: &str = "frame time  mean ";
    pub const P95: &str = " ms  p95 ";
    pub const MAX: &str = " ms  max ";
    pub const MS: &str = " ms";
    pub const NOT_SHOWN: &str = "not shown  ";
    pub const FRAMES: &str = " frames";
    pub const SHOW_TIME: &str = "show time   mean ";
    pub const CAST: &str = "cast  ";
    pub const GPU: &str = "GPU buffers (dmabuf)";
    pub const SHARED: &str = "shared memory";
    pub const CPU: &str = "CPU (% of one core)  devkit ";
    pub const COMPOSITOR: &str = "  compositor ";
    pub const SESSION: &str = "  session ";
    pub const AGO: &str = " s ago)";
    pub const DRAW: &str = "compositor draw   mean ";
    pub const INTERVAL: &str = "presented every   mean ";
    pub const MISSED: &str = "missed refreshes  ";
    pub const OF: &str = "  of ";
    pub const DRIVER: &str = "driver  ";

    /// Every text above.
    #[cfg(test)]
    pub const ALL: &[&str] = &[
        NEW_FRAMES, OUTPUT_HZ, HZ, FRAME_TIME, P95, MAX, MS, NOT_SHOWN, FRAMES, SHOW_TIME, CAST, GPU, SHARED, CPU,
        COMPOSITOR, SESSION, AGO, DRAW, INTERVAL, MISSED, OF, DRIVER,
    ];
}

/// How a cast's frames reach the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastPath {
    /// The session's GPU buffers (dmabufs), copied into the window's texture on the GPU.
    Gpu,
    /// Shared memory, uploaded to the window's texture.
    Shared,
}

impl CastPath {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Gpu => label::GPU,
            Self::Shared => label::SHARED,
        }
    }
}

/// The last CPU readings, each a share of one core in percent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CpuShown {
    pub devkit: Option<f64>,
    pub compositor: Option<f64>,
    pub session: Option<f64>,
}

/// What the overlay of one output shows this frame.
pub struct HudView<'a> {
    /// The output's two lines ([`gnoblin_client::display`]).
    pub output: [String; 2],
    /// The output mode's refresh rate, in whole hertz, when the mode names one.
    pub refresh: Option<u32>,
    pub path: Option<CastPath>,
    pub history: Option<&'a FrameHistory>,
    pub cpu: CpuShown,
    pub now: Instant,
    /// The compositor's own frame figures for the output, once it presented frames.
    pub frames: Option<CompositorFrames>,
    /// What draws the output, once the session reported it.
    pub renderer: Option<&'a RendererReport>,
}

/// A run of the overlay's text: its text, its size and its colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub size: f32,
    pub colour: Color32,
}

fn span(text: impl Into<String>, size: f32, colour: Color32) -> Span {
    Span {
        text: text.into(),
        size,
        colour,
    }
}

/// The overlay's text: the lines above the sparkline and the lines under it.
#[derive(Clone, Debug, PartialEq)]
pub struct HudText {
    pub head: Vec<Vec<Span>>,
    pub tail: Vec<Vec<Span>>,
}

#[cfg(test)]
impl HudText {
    /// Each line as plain text, the first first.
    #[must_use]
    pub fn plain(&self) -> Vec<String> {
        self.head
            .iter()
            .chain(&self.tail)
            .map(|line| line.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }
}

/// The overlay's text for `view` at `detail`: numbers at fixed widths, bad ones tinted, unknown ones absent.
#[must_use]
pub fn hud_text(view: &HudView<'_>, detail: Detail) -> HudText {
    let text = colour::TEXT;
    let dim = colour::TEXT_BACKDROP;
    let warn = colour::WARN;
    let mut head = Vec::new();
    let mut tail = Vec::new();

    let rate = view.history.map_or(0, |history| history.rate(view.now));
    let size = if detail == Detail::Full { BIG } else { SMALL };
    let mut first = vec![
        span(format!("{rate:>3}"), size, text),
        span(label::NEW_FRAMES, SMALL, dim),
    ];
    if let Some(refresh) = view.refresh {
        first.push(span(label::OUTPUT_HZ, SMALL, dim));
        first.push(span(format!("{refresh}"), SMALL, text));
        first.push(span(label::HZ, SMALL, dim));
    }
    head.push(first);

    let output = |lines: &mut Vec<Vec<Span>>| {
        for line in &view.output {
            lines.push(vec![span(line.clone(), SMALL, text)]);
        }
    };
    if detail == Detail::Compact {
        output(&mut head);
        return HudText { head, tail };
    }

    if let Some((summary, age)) = view.history.and_then(|history| history.recent(view.now)) {
        let period = view.refresh.map(|refresh| 1000.0 / f64::from(refresh));
        let p95_bad = period.is_some_and(|period| summary.interval.p95 > period * 1.5);
        let mut frame_time = vec![
            span(label::FRAME_TIME, SMALL, dim),
            span(format!("{:>5.1}", summary.interval.mean), SMALL, text),
            span(label::P95, SMALL, dim),
            span(
                format!("{:>5.1}", summary.interval.p95),
                SMALL,
                if p95_bad { warn } else { text },
            ),
            span(label::MAX, SMALL, dim),
            span(format!("{:>5.1}", summary.interval.max), SMALL, text),
            span(label::MS, SMALL, dim),
        ];
        let stale = age_note(age);
        if let Some(note) = &stale {
            frame_time.push(span(note.clone(), SMALL, dim));
        }
        head.push(frame_time);
        if summary.skipped > 0 {
            head.push(vec![
                span(label::NOT_SHOWN, SMALL, dim),
                span(format!("{:>3}", summary.skipped), SMALL, text),
                span(label::FRAMES, SMALL, dim),
            ]);
        }
        let mut show = vec![
            span(label::SHOW_TIME, SMALL, dim),
            span(format!("{:>5.2}", summary.present.mean), SMALL, text),
            span(label::MAX, SMALL, dim),
            span(format!("{:>5.2}", summary.present.max), SMALL, text),
            span(label::MS, SMALL, dim),
        ];
        if let Some(note) = stale {
            show.push(span(note, SMALL, dim));
        }
        head.push(show);
    }

    if let Some(frames) = view.frames {
        head.push(vec![
            span(label::DRAW, SMALL, dim),
            span(format!("{:>5.2}", frames.draw_ms), SMALL, text),
            span(label::MAX, SMALL, dim),
            span(format!("{:>5.2}", frames.draw_max_ms), SMALL, text),
            span(label::MS, SMALL, dim),
        ]);
        if frames.interval_ms > 0.0 {
            head.push(vec![
                span(label::INTERVAL, SMALL, dim),
                span(format!("{:>5.1}", frames.interval_ms), SMALL, text),
                span(label::MAX, SMALL, dim),
                span(format!("{:>5.1}", frames.interval_max_ms), SMALL, text),
                span(label::MS, SMALL, dim),
            ]);
        }
        head.push(vec![
            span(label::MISSED, SMALL, dim),
            span(format!("{:>3}", frames.missed), SMALL, text),
            span(label::OF, SMALL, dim),
            span(format!("{}", frames.presented), SMALL, text),
            span(label::FRAMES, SMALL, dim),
        ]);
    }

    output(&mut tail);
    if let Some(renderer) = view.renderer {
        tail.push(vec![span(renderer.api_line(), SMALL, text)]);
        if let Some(driver) = renderer.driver_line() {
            tail.push(vec![span(label::DRIVER, SMALL, dim), span(driver, SMALL, text)]);
        }
    }
    if let Some(path) = view.path {
        tail.push(vec![span(label::CAST, SMALL, dim), span(path.label(), SMALL, text)]);
    }
    let share = |value: f64| {
        span(
            format!("{value:>5.1}"),
            SMALL,
            if value > CPU_BAD { warn } else { text },
        )
    };
    if let Some(devkit) = view.cpu.devkit {
        let mut cpu = vec![span(label::CPU, SMALL, dim), share(devkit)];
        if let Some(compositor) = view.cpu.compositor {
            cpu.extend([span(label::COMPOSITOR, SMALL, dim), share(compositor)]);
        }
        if let Some(session) = view.cpu.session {
            cpu.extend([span(label::SESSION, SMALL, dim), share(session)]);
        }
        tail.push(cpu);
    }
    HudText { head, tail }
}

/// `  (12 s ago)` for numbers worked out [`STALE`] or longer ago.
fn age_note(age: Duration) -> Option<String> {
    (age >= STALE).then(|| format!("  ({}{}", age.as_secs(), label::AGO))
}

/// A line of spans laid out on one row in the monospace font.
fn line_job(spans: &[Span]) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for span in spans {
        job.append(
            &span.text,
            0.0,
            egui::TextFormat::simple(egui::FontId::monospace(span.size), span.colour),
        );
    }
    job.wrap.max_rows = 1;
    job
}

/// Paints the overlay of `view` in `state.corner` of `area` (the output's picture), on a layer of its own above the
/// window's panels and below its menus, at `state.detail`. Paints only: it allocates nothing and senses nothing.
/// Answers where it is.
pub fn paint(ctx: &egui::Context, area: Rect, state: PanelState, view: &HudView<'_>) -> Rect {
    let painter = ctx
        .layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::unique("gnoblin-devkit-stats-overlay"),
        ))
        .with_clip_rect(area);
    let text = hud_text(view, state.detail);
    let layout =
        |lines: &[Vec<Span>]| -> Vec<_> { lines.iter().map(|spans| painter.layout_job(line_job(spans))).collect() };
    let (head, tail) = (layout(&text.head), layout(&text.tail));
    let graph = state.detail == Detail::Full;
    let text_width = head
        .iter()
        .chain(&tail)
        .map(|galley| galley.size().x)
        .fold(0.0, f32::max);
    let width = if graph { text_width.max(150.0) } else { text_width };
    let mut height: f32 = head.iter().chain(&tail).map(|galley| galley.size().y).sum();
    if graph {
        height += GRAPH_HEIGHT + 6.0;
    }
    let size = (Vec2::new(width, height) + Vec2::splat(PADDING * 2.0)).ceil();
    let min = match state.corner {
        Corner::TopLeft => area.min + Vec2::splat(INSET),
        Corner::TopRight => Pos2::new(area.max.x - INSET - size.x, area.min.y + INSET),
        Corner::BottomLeft => Pos2::new(area.min.x + INSET, area.max.y - INSET - size.y),
        Corner::BottomRight => area.max - Vec2::splat(INSET) - size,
    };
    let rect = Rect::from_min_size(min.round(), size);
    painter.rect_filled(rect, 0.0, BACKGROUND);
    let mut y = rect.min.y + PADDING;
    for galley in head {
        let height = galley.size().y;
        painter.galley(Pos2::new(rect.min.x + PADDING, y), galley, colour::TEXT);
        y += height;
    }
    if graph {
        let graph_rect = Rect::from_min_size(Pos2::new(rect.min.x + PADDING, y + 3.0), Vec2::new(width, GRAPH_HEIGHT));
        sparkline(&painter, graph_rect, view);
        y += GRAPH_HEIGHT + 6.0;
    }
    for galley in tail {
        let height = galley.size().y;
        painter.galley(Pos2::new(rect.min.x + PADDING, y), galley, colour::TEXT);
        y += height;
    }
    rect
}

/// The sparkline of the frame intervals in `rect`, newest at the right, with a line at the output's refresh period.
fn sparkline(painter: &egui::Painter, rect: Rect, view: &HudView<'_>) {
    painter.rect_filled(rect, 0.0, Color32::from_black_alpha(70));
    let Some(history) = view.history.filter(|history| !history.samples().is_empty()) else {
        return;
    };
    let longest = history
        .samples()
        .iter()
        .filter_map(|sample| sample.interval_ms)
        .fold(0.0_f32, f32::max);
    let top = graph_top(longest);
    let y = |ms: f32| rect.max.y - (ms.min(top) / top) * (rect.height() - 2.0) - 1.0;
    let right = history.elapsed(view.now).as_secs_f32();
    let span = stats::GRAPH_SPAN.as_secs_f32();
    let x = |at: Duration| rect.max.x - (right - at.as_secs_f32()) / span * rect.width();
    if let Some(refresh) = view.refresh {
        #[allow(clippy::cast_possible_truncation)]
        let period = (1000.0 / f64::from(refresh)) as f32;
        if period < top {
            painter.hline(
                rect.x_range(),
                y(period).round() + 0.5,
                Stroke::new(1.0, colour::TEXT_BACKDROP.gamma_multiply(0.6)),
            );
        }
    }
    let intervals: Vec<Pos2> = history
        .samples()
        .iter()
        .filter_map(|sample| sample.interval_ms.map(|ms| Pos2::new(x(sample.at), y(ms))))
        .collect();
    painter.line(intervals, Stroke::new(1.0, colour::TEXT));
}

/// The sparkline's top, in milliseconds: the first of 40, 70 and 100 above the longest interval, else 250, so a 60
/// or 30 frames a second cast has room above its line and one long stall does not flatten the rest.
#[must_use]
pub fn graph_top(longest_ms: f32) -> f32 {
    [40.0, 70.0, 100.0]
        .into_iter()
        .find(|top| longest_ms < *top)
        .unwrap_or(250.0)
}

/// The CPU of the devkit, the compositor and the session, read while the overlay is shown.
#[derive(Debug, Default)]
struct Cpu {
    at: Option<Instant>,
    devkit: CpuMeter,
    compositor: CpuMeter,
    session: TreeMeter,
    root: Option<u32>,
    compositor_pid: Option<u32>,
    tree: Vec<u32>,
    tree_at: Option<Instant>,
    shown: CpuShown,
}

impl Cpu {
    /// Reads the CPU times once [`CPU_PERIOD`] has passed since the last reading.
    fn sample(&mut self, now: Instant, root: Option<u32>) {
        if self.at.is_some_and(|at| now.saturating_duration_since(at) < CPU_PERIOD) {
            return;
        }
        self.at = Some(now);
        let proc = Path::new("/proc");
        if root != self.root {
            // Another session (a restart): its processes are counted from scratch.
            self.root = root;
            self.tree.clear();
            self.tree_at = None;
            self.compositor_pid = None;
            self.compositor.reset();
            self.session.reset();
            self.shown.compositor = None;
            self.shown.session = None;
        }
        if let Some(root) = root
            && self
                .tree_at
                .is_none_or(|at| now.saturating_duration_since(at) >= TREE_PERIOD)
        {
            self.tree = launch::descendants(proc, root);
            self.tree_at = Some(now);
            let found = stats::compositor_among(proc, &self.tree);
            if found != self.compositor_pid {
                self.compositor_pid = found;
                self.compositor.reset();
            }
        }
        self.shown.devkit =
            stats::read_ticks(proc, std::process::id()).and_then(|ticks| self.devkit.sample(now, ticks));
        self.shown.compositor = self
            .compositor_pid
            .and_then(|pid| stats::read_ticks(proc, pid))
            .and_then(|ticks| self.compositor.sample(now, ticks))
            .or(self.shown.compositor.filter(|_| self.compositor_pid.is_some()));
        if root.is_some() {
            let readings: Vec<(u32, u64)> = root
                .into_iter()
                .chain(self.tree.iter().copied())
                .filter_map(|pid| stats::read_ticks(proc, pid).map(|ticks| (pid, ticks)))
                .collect();
            self.shown.session = self.session.sample(now, &readings).or(self.shown.session);
        }
    }
}

/// The stats overlay's kept state and its CPU readings.
pub struct StatsPanel {
    memory: PanelMemory,
    cpu: Cpu,
}

impl StatsPanel {
    /// The overlay as the last run left it ([`PanelState::path`]).
    #[must_use]
    pub fn load() -> Self {
        Self {
            memory: PanelMemory::load(PanelState::path()),
            cpu: Cpu::default(),
        }
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.memory.is_open()
    }

    #[must_use]
    pub fn state(&self) -> PanelState {
        self.memory.state()
    }

    pub fn toggle(&mut self) {
        self.memory.toggle();
    }

    pub fn set_corner(&mut self, corner: Corner) {
        self.memory.set_corner(corner);
    }

    pub fn set_detail(&mut self, detail: Detail) {
        self.memory.set_detail(detail);
    }

    /// The last CPU readings.
    #[must_use]
    pub fn cpu(&self) -> CpuShown {
        self.cpu.shown
    }

    /// Once a frame: while the overlay is shown, reads the CPU (`root` is a started session's root process) and has
    /// the window drawn again after [`REFRESH`]; keeps a changed state. Answers a line for the log when the state
    /// could not be kept.
    pub fn tick(&mut self, ctx: &egui::Context, now: Instant, root: Option<u32>) -> Option<String> {
        if self.memory.is_open() {
            self.cpu.sample(now, root);
            ctx.request_repaint_after(REFRESH);
        }
        self.memory.save().err()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: [&str; 2] = [
        "NESTED-1  1280x800@60  scale 1.50  supersample 2.00",
        "          logical 853x533  render 2560x1600 @3.00",
    ];

    /// `frames` frames `interval_ms` apart from `start`, each shown in 0.8 ms.
    fn history(start: Instant, interval_ms: u64, frames: u64) -> FrameHistory {
        let mut history = FrameHistory::new(start);
        for frame in 1..=frames {
            history.record(
                start + Duration::from_millis(frame * interval_ms),
                Duration::from_micros(800),
                frame,
            );
        }
        history
    }

    fn view<'a>(history: Option<&'a FrameHistory>, cpu: CpuShown, now: Instant) -> HudView<'a> {
        HudView {
            output: OUTPUT.map(str::to_owned),
            refresh: Some(60),
            path: Some(CastPath::Gpu),
            history,
            cpu,
            now,
            frames: None,
            renderer: None,
        }
    }

    #[test]
    fn the_graph_top_leaves_room_above_the_longest_interval() {
        assert_eq!(graph_top(0.0), 40.0);
        assert_eq!(graph_top(16.7), 40.0);
        assert_eq!(graph_top(45.0), 70.0);
        assert_eq!(graph_top(99.0), 100.0);
        assert_eq!(graph_top(1500.0), 250.0, "a stall is cut at the top");
    }

    #[test]
    fn the_overlay_says_what_was_measured_with_units_and_tints_what_is_bad() {
        let start = Instant::now();
        let busy = history(start, 16, 125);
        let now = start + Duration::from_millis(16 * 125);
        let cpu = CpuShown {
            devkit: Some(7.25),
            compositor: Some(64.0),
            session: Some(71.5),
        };
        let compact = hud_text(&view(Some(&busy), cpu, now), Detail::Compact);
        assert_eq!(
            compact.plain(),
            [" 63 new frames/s  output 60 Hz", OUTPUT[0], OUTPUT[1]],
            "compact: the new frames and the output's two lines"
        );
        let full = hud_text(&view(Some(&busy), cpu, now), Detail::Full);
        assert_eq!(
            full.plain(),
            [
                " 63 new frames/s  output 60 Hz",
                "frame time  mean  16.0 ms  p95  16.0 ms  max  16.0 ms",
                "show time   mean  0.80 ms  max  0.80 ms",
                OUTPUT[0],
                OUTPUT[1],
                "cast  GPU buffers (dmabuf)",
                "CPU (% of one core)  devkit   7.2  compositor  64.0  session  71.5",
            ]
        );
        assert!(
            full.head
                .iter()
                .chain(&full.tail)
                .flatten()
                .all(|span| span.colour != colour::WARN),
            "nothing is bad"
        );

        // 30 frames a second on a 60 Hz output and a busy compositor: the p95 and that CPU share are amber.
        let slow = history(start, 33, 70);
        let busy_cpu = CpuShown {
            compositor: Some(103.0),
            ..cpu
        };
        let full = hud_text(
            &view(Some(&slow), busy_cpu, start + Duration::from_millis(33 * 70)),
            Detail::Full,
        );
        let tinted: Vec<&str> = full
            .head
            .iter()
            .chain(&full.tail)
            .flatten()
            .filter(|span| span.colour == colour::WARN)
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(
            tinted,
            [" 33.0", "103.0"],
            "the p95 over 1.5 frames, and the compositor's CPU"
        );
    }

    #[test]
    fn what_is_not_known_is_not_shown_and_old_numbers_say_how_old() {
        let start = Instant::now();
        // Nothing yet: the count and the output's lines; no frame time, no cast path, no CPU.
        let empty = HudView {
            path: None,
            refresh: None,
            ..view(None, CpuShown::default(), start)
        };
        assert_eq!(
            hud_text(&empty, Detail::Full).plain(),
            ["  0 new frames/s", OUTPUT[0], OUTPUT[1]]
        );

        // A session that draws now and then: new frames counted, no frame times.
        let still = history(start, 400, 10);
        let now = start + Duration::from_millis(4000);
        let lines = hud_text(&view(Some(&still), CpuShown::default(), now), Detail::Full).plain();
        assert_eq!(lines[0], "  3 new frames/s  output 60 Hz", "3.2, 3.6 and 4 s");
        assert!(!lines.iter().any(|line| line.starts_with("frame time")), "{lines:?}");

        // Busy, then still for 12 s: the busy numbers with their age.
        let busy = history(start, 16, 125);
        let later = start + Duration::from_millis(16 * 125) + Duration::from_secs(12);
        let lines = hud_text(&view(Some(&busy), CpuShown::default(), later), Detail::Full).plain();
        assert_eq!(lines[0], "  0 new frames/s  output 60 Hz");
        assert_eq!(
            lines[1],
            "frame time  mean  16.0 ms  p95  16.0 ms  max  16.0 ms  (12 s ago)"
        );
        assert!(
            !lines.iter().any(|line| line.starts_with("CPU")),
            "no reading, no CPU line: {lines:?}"
        );
    }

    #[test]
    fn the_compositors_own_timing_and_its_renderer_are_shown_as_the_session_reports_them() {
        let start = Instant::now();
        let renderer = RendererReport {
            kind: "gles".to_owned(),
            api_version: "3.2".to_owned(),
            device: "AMD Radeon RX 9060 XT (radeonsi, gfx1200)".to_owned(),
            driver: "radeonsi".to_owned(),
            driver_info: "Mesa 25.1.3".to_owned(),
        };
        let frames = CompositorFrames {
            draw_ms: 1.25,
            draw_max_ms: 3.5,
            interval_ms: 16.7,
            interval_max_ms: 33.4,
            missed: 2,
            presented: 1200,
        };
        let reported = HudView {
            frames: Some(frames),
            renderer: Some(&renderer),
            ..view(None, CpuShown::default(), start)
        };
        assert_eq!(
            hud_text(&reported, Detail::Full).plain(),
            [
                "  0 new frames/s  output 60 Hz",
                "compositor draw   mean  1.25 ms  max  3.50 ms",
                "presented every   mean  16.7 ms  max  33.4 ms",
                "missed refreshes    2  of 1200 frames",
                OUTPUT[0],
                OUTPUT[1],
                "OpenGL ES 3.2 · AMD Radeon RX 9060 XT (radeonsi, gfx1200)",
                "driver  radeonsi  Mesa 25.1.3",
                "cast  GPU buffers (dmabuf)",
            ]
        );
        assert_eq!(
            hud_text(&reported, Detail::Compact).plain(),
            ["  0 new frames/s  output 60 Hz", OUTPUT[0], OUTPUT[1]],
            "compact stays the count and the output"
        );

        // A period with no two frames drawn back to back has no interval: its line is absent, the rest stays.
        let no_interval = HudView {
            frames: Some(CompositorFrames {
                interval_ms: 0.0,
                interval_max_ms: 0.0,
                ..frames
            }),
            renderer: None,
            ..view(None, CpuShown::default(), start)
        };
        let lines = hud_text(&no_interval, Detail::Full).plain();
        assert!(
            !lines.iter().any(|line| line.starts_with("presented every")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.starts_with("compositor draw")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.starts_with("driver")),
            "no renderer reported: {lines:?}"
        );
    }

    /// One frame of a window whose whole area is the stream (a click-and-drag response, as the window's) with the
    /// overlay painted over it, with `events`; answers whether the stream was clicked and hovered, and the overlay.
    fn frame(ctx: &egui::Context, state: PanelState, events: Vec<egui::Event>) -> (bool, bool, Rect) {
        let start = Instant::now();
        let busy = history(start, 16, 60);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events,
            ..egui::RawInput::default()
        };
        let mut shown = (false, false, Rect::NOTHING);
        let mut output = ctx.run_ui(input, |ui| {
            let area = ui.max_rect();
            let stream = ui.allocate_rect(area, egui::Sense::click_and_drag());
            let overlay = paint(ui.ctx(), area, state, &view(Some(&busy), CpuShown::default(), start));
            shown = (stream.clicked(), stream.hovered(), overlay);
        });
        output.textures_delta.clear();
        shown
    }

    #[test]
    fn the_overlay_takes_no_input_and_sits_in_its_corner() {
        let ctx = egui::Context::default();
        crate::style::apply(&ctx);
        let state = PanelState {
            open: true,
            corner: Corner::TopLeft,
            detail: Detail::Full,
        };
        let (_, _, overlay) = frame(&ctx, state, Vec::new());
        assert!(overlay.is_positive());
        assert_eq!(overlay.min, Pos2::new(INSET, INSET), "top left, inset");
        let at = overlay.center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        frame(&ctx, state, vec![egui::Event::PointerMoved(at), button(true)]);
        let (clicked, hovered, _) = frame(&ctx, state, vec![button(false)]);
        assert!(hovered, "the stream under the overlay is hovered");
        assert!(clicked, "a click on the overlay is the stream's");

        for (corner, check) in [
            (Corner::TopRight, (800.0 - INSET, INSET)),
            (Corner::BottomLeft, (INSET, 600.0 - INSET)),
            (Corner::BottomRight, (800.0 - INSET, 600.0 - INSET)),
        ] {
            let (_, _, rect) = frame(&ctx, PanelState { corner, ..state }, Vec::new());
            let corner_point = match corner {
                Corner::TopRight => Pos2::new(rect.max.x, rect.min.y),
                Corner::BottomLeft => Pos2::new(rect.min.x, rect.max.y),
                _ => rect.max,
            };
            assert_eq!(corner_point, Pos2::new(check.0, check.1), "{corner:?}");
        }
        let (_, _, compact) = frame(
            &ctx,
            PanelState {
                detail: Detail::Compact,
                ..state
            },
            Vec::new(),
        );
        assert!(compact.height() < 70.0, "compact is three short lines: {compact:?}");
    }
}
