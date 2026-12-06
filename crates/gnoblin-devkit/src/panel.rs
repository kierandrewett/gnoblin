//! The stats overlay: a heads-up display pinned to a corner of each output's picture, after the overlays people already
//! read every day: MangoHud and the DXVK HUD (a big frame rate, then dense one-line label/value pairs and a frame-time
//! graph), Steam's performance overlay and the RivaTuner/MSI Afterburner OSD (a corner, a translucent dark box, values
//! tinted when they are bad), and the frame-rate meter and frame rendering stats of Chrome's and Firefox's developer
//! tools (a small sparkline of frame times with a 60 frames-a-second line).
//!
//! It is an overlay, not a window: no title bar, no border, nothing to drag, and it takes no input. It is painted on
//! a layer of its own above the stream after the stream has taken its input, and it allocates no widget, so a press, a
//! scroll or a key over it goes to the session as if it were not there, and what is under it stays visible through its
//! translucent background. Shown and hidden with *Show stats* in the menu and Ctrl+Shift+F12; its corner (top left by
//! default) and its detail (one compact line, or full) are chosen in the menu's *Stats overlay* submenu. All three are
//! kept in `$XDG_STATE_HOME/gnoblin/devkit-panel` ([`PanelMemory`]).
//!
//! What it shows ([`gnoblin_devkit::stats`] has the numbers), for the output whose picture it is over:
//!
//! - compact: `58 fps  17.2 ms  p95 31.4`;
//! - full: that first line large, a sparkline of the last [`stats::GRAPH_SPAN`] of frame intervals (and present times)
//!   with a 16.7 ms guide, then short lines: p95 and max frame time and the frames replaced before they were shown; the
//!   present time and the devkit's own egui pass; the renderer and the cast path (GPU buffers or shared memory); the
//!   mode and scale; the CPU of the devkit, the compositor and the session (a share of one core each, read from
//!   `/proc` once a second while the overlay is shown).
//!
//! Numbers are set in the monospace font at fixed widths, so they do not jiggle. A frame rate below the output's
//! refresh, a 95th percentile longer than one and a half refresh periods and a CPU share over 80 % are tinted.
//!
//! The compositor publishes no frame timing of its own over the IPC (its draw time, presentation interval and missed
//! frames); the full overlay says so on its last line.

use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use gnoblin_devkit::launch;
use gnoblin_devkit::stats::{
    self, Corner, CpuMeter, Detail, FrameHistory, FrameSummary, PanelMemory, PanelState, TreeMeter,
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

/// The size of the first line's frame rate, in points.
const BIG: f32 = 20.0;

/// The size of the other lines, in points.
const SMALL: f32 = 11.5;

/// The sparkline's height, in points.
const GRAPH_HEIGHT: f32 = 30.0;

/// The overlay's background: the frame's colour at 62 %.
const BACKGROUND: Color32 = Color32::from_rgba_premultiplied(28, 28, 30, 158);

/// The sparkline's line of present times.
const PRESENT_COLOUR: Color32 = Color32::from_rgb(0x4f, 0xb6, 0xa8);

/// A CPU share above this is tinted, in percent of one core.
const CPU_BAD: f64 = 80.0;

/// The fixed texts of the overlay; the window's test checks the fonts have a glyph for each.
pub mod label {
    pub const GPU: &str = "GPU";
    pub const SHARED: &str = "SHM";
    pub const NO_FRAMES: &str = "no frames yet";
    pub const COMPOSITOR_TIMING: &str = "compositor timing: not published yet";
    pub const ATTACHED: &str = "attached";

    /// Every text above.
    #[cfg(test)]
    pub const ALL: &[&str] = &[GPU, SHARED, NO_FRAMES, COMPOSITOR_TIMING, ATTACHED];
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
    pub renderer: &'a str,
    /// The output's mode, `<width>x<height>@<refresh>`.
    pub mode: &'a str,
    pub scale: f64,
    pub path: Option<CastPath>,
    pub history: Option<&'a FrameHistory>,
    /// How long the devkit's last egui pass took, in milliseconds.
    pub ui_pass_ms: Option<f32>,
    pub cpu: CpuShown,
    /// Whether the session is one the devkit started (its processes are the devkit's to read).
    pub owned: bool,
    pub now: Instant,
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

/// The overlay's text: the first line, then (full only) the lines under the sparkline.
#[derive(Clone, Debug, PartialEq)]
pub struct HudText {
    pub head: Vec<Span>,
    pub lines: Vec<Vec<Span>>,
}

#[cfg(test)]
impl HudText {
    /// Each line as plain text, the first first.
    #[must_use]
    pub fn plain(&self) -> Vec<String> {
        std::iter::once(&self.head)
            .chain(&self.lines)
            .map(|line| line.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }
}

/// The refresh rate a mode names (`1280x800@60.000` is 60), when it names one.
#[must_use]
pub fn refresh_of(mode: &str) -> Option<f64> {
    mode.split_once('@')
        .and_then(|(_, refresh)| refresh.parse::<f64>().ok())
        .filter(|refresh| *refresh > 0.0)
}

/// A mode as the overlay writes it: `1280x800@60` (the refresh without decimals that say nothing).
fn short_mode(mode: &str) -> String {
    match mode.split_once('@') {
        Some((size, refresh)) => {
            let refresh = refresh.trim_end_matches('0').trim_end_matches('.');
            format!("{size}@{refresh}")
        }
        None => mode.to_owned(),
    }
}

/// The overlay's text for `view` at `detail`: numbers at fixed widths, bad ones tinted.
#[must_use]
pub fn hud_text(view: &HudView<'_>, detail: Detail) -> HudText {
    let text = colour::TEXT;
    let dim = colour::TEXT_BACKDROP;
    let warn = colour::WARN;
    let refresh = refresh_of(view.mode);
    let period = refresh.map(|refresh| 1000.0 / refresh);
    let summary = view.history.and_then(FrameHistory::summary);
    let Some(summary) = summary else {
        let size = if detail == Detail::Full { BIG * 0.7 } else { SMALL };
        let head = vec![span(label::NO_FRAMES, size, dim)];
        return HudText {
            head,
            lines: match detail {
                Detail::Compact => Vec::new(),
                Detail::Full => full_lines(view, None),
            },
        };
    };
    let fps_bad = refresh.is_some_and(|refresh| summary.fps < refresh * 0.95);
    let p95_bad = period.is_some_and(|period| summary.interval.p95 > period * 1.5);
    let fps_colour = if fps_bad { warn } else { text };
    let p95_colour = if p95_bad { warn } else { text };
    let head = match detail {
        Detail::Compact => vec![
            span(format!("{:>3.0}", summary.fps), SMALL, fps_colour),
            span(" fps ", SMALL, dim),
            span(format!("{:>5.1}", summary.interval.mean), SMALL, text),
            span(" ms  p95 ", SMALL, dim),
            span(format!("{:>5.1}", summary.interval.p95), SMALL, p95_colour),
        ],
        Detail::Full => vec![
            span(format!("{:>3.0}", summary.fps), BIG, fps_colour),
            span(" fps ", SMALL, dim),
            span(format!("{:>5.1}", summary.interval.mean), BIG * 0.7, text),
            span(" ms", SMALL, dim),
        ],
    };
    HudText {
        head,
        lines: match detail {
            Detail::Compact => Vec::new(),
            Detail::Full => full_lines(view, Some((&summary, p95_colour))),
        },
    }
}

/// The lines under the sparkline.
fn full_lines(view: &HudView<'_>, summary: Option<(&FrameSummary, Color32)>) -> Vec<Vec<Span>> {
    let text = colour::TEXT;
    let dim = colour::TEXT_BACKDROP;
    let mut lines = Vec::new();
    if let Some((summary, p95_colour)) = summary {
        lines.push(vec![
            span("p95 ", SMALL, dim),
            span(format!("{:>5.1}", summary.interval.p95), SMALL, p95_colour),
            span("  max ", SMALL, dim),
            span(format!("{:>5.1}", summary.interval.max), SMALL, text),
            span(" ms  skip ", SMALL, dim),
            span(format!("{:>3}", summary.skipped), SMALL, text),
        ]);
        let mut present = vec![
            span("show ", SMALL, dim),
            span(format!("{:>5.2}", summary.present.mean), SMALL, text),
            span("  max ", SMALL, dim),
            span(format!("{:>5.2}", summary.present.max), SMALL, text),
            span(" ms", SMALL, dim),
        ];
        if let Some(ms) = view.ui_pass_ms {
            present.push(span("  ui ", SMALL, dim));
            present.push(span(format!("{ms:>4.1}"), SMALL, text));
        }
        lines.push(present);
    }
    lines.push(vec![
        span(view.renderer, SMALL, text),
        span(" · ", SMALL, dim),
        span(view.path.map_or("–", CastPath::label), SMALL, text),
        span(" · ", SMALL, dim),
        span(format!("{} ×{:.2}", short_mode(view.mode), view.scale), SMALL, text),
    ]);
    let share = |value: Option<f64>| {
        value.map_or_else(
            || span("    –", SMALL, dim),
            |value| {
                span(
                    format!("{value:>5.1}"),
                    SMALL,
                    if value > CPU_BAD { colour::WARN } else { text },
                )
            },
        )
    };
    let mut cpu = vec![span("cpu dk ", SMALL, dim), share(view.cpu.devkit)];
    if view.owned {
        cpu.extend([
            span(" comp ", SMALL, dim),
            share(view.cpu.compositor),
            span(" sess ", SMALL, dim),
            share(view.cpu.session),
        ]);
    } else {
        cpu.push(span(format!("  {}", label::ATTACHED), SMALL, dim));
    }
    cpu.push(span(" %", SMALL, dim));
    lines.push(cpu);
    lines.push(vec![span(label::COMPOSITOR_TIMING, SMALL, dim)]);
    lines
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
    let galleys: Vec<_> = std::iter::once(&text.head)
        .chain(&text.lines)
        .map(|spans| painter.layout_job(line_job(spans)))
        .collect();
    let graph = state.detail == Detail::Full;
    let text_width = galleys.iter().map(|galley| galley.size().x).fold(0.0, f32::max);
    let width = if graph { text_width.max(150.0) } else { text_width };
    let mut height: f32 = galleys.iter().map(|galley| galley.size().y).sum();
    if graph {
        height += GRAPH_HEIGHT + 4.0;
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
    for (index, galley) in galleys.into_iter().enumerate() {
        let height = galley.size().y;
        painter.galley(Pos2::new(rect.min.x + PADDING, y), galley, colour::TEXT);
        y += height;
        if index == 0 && graph {
            let graph_rect =
                Rect::from_min_size(Pos2::new(rect.min.x + PADDING, y + 2.0), Vec2::new(width, GRAPH_HEIGHT));
            sparkline(&painter, graph_rect, view);
            y += GRAPH_HEIGHT + 4.0;
        }
    }
    rect
}

/// The sparkline of the frame intervals and the present times in `rect`, newest at the right, with a line at the
/// output's refresh period.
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
    #[allow(clippy::cast_possible_truncation)]
    let period = refresh_of(view.mode).map_or(1000.0 / 60.0, |refresh| (1000.0 / refresh) as f32);
    if period < top {
        painter.hline(
            rect.x_range(),
            y(period).round() + 0.5,
            Stroke::new(1.0, colour::TEXT_BACKDROP.gamma_multiply(0.6)),
        );
    }
    let presents: Vec<Pos2> = history
        .samples()
        .iter()
        .map(|sample| Pos2::new(x(sample.at), y(sample.present_ms)))
        .collect();
    let intervals: Vec<Pos2> = history
        .samples()
        .iter()
        .filter_map(|sample| sample.interval_ms.map(|ms| Pos2::new(x(sample.at), y(ms))))
        .collect();
    painter.line(presents, Stroke::new(1.0, PRESENT_COLOUR));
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
            renderer: "OpenGL ES",
            mode: "1280x800@60.000",
            scale: 1.0,
            path: Some(CastPath::Gpu),
            history,
            ui_pass_ms: Some(1.25),
            cpu,
            owned: true,
            now,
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
    fn modes_read_as_refresh_and_short_text() {
        assert_eq!(refresh_of("1280x800@60.000"), Some(60.0));
        assert_eq!(refresh_of("1280x800"), None);
        assert_eq!(short_mode("1280x800@60.000"), "1280x800@60");
        assert_eq!(short_mode("2560x1440@59.951"), "2560x1440@59.951");
    }

    #[test]
    fn the_overlay_text_is_dense_fixed_width_and_tints_what_is_bad() {
        let start = Instant::now();
        let smooth = history(start, 16, 120);
        let now = start + Duration::from_millis(16 * 120);
        let cpu = CpuShown {
            devkit: Some(7.25),
            compositor: Some(64.0),
            session: Some(71.5),
        };
        let compact = hud_text(&view(Some(&smooth), cpu, now), Detail::Compact);
        assert_eq!(compact.plain(), [" 62 fps  16.0 ms  p95  16.0"]);
        assert!(compact.lines.is_empty(), "compact is one line");
        assert!(
            compact.head.iter().all(|span| span.colour != colour::WARN),
            "62 fps at 60 Hz is not bad"
        );

        let full = hud_text(&view(Some(&smooth), cpu, now), Detail::Full);
        assert_eq!(
            full.plain(),
            [
                " 62 fps  16.0 ms",
                "p95  16.0  max  16.0 ms  skip   0",
                "show  0.80  max  0.80 ms  ui  1.2",
                "OpenGL ES · GPU · 1280x800@60 ×1.00",
                "cpu dk   7.2 comp  64.0 sess  71.5 %",
                label::COMPOSITOR_TIMING,
            ]
        );
        assert!(
            full.plain().iter().all(|line| line.chars().count() <= 40),
            "every line short"
        );

        // 30 frames a second on a 60 Hz output, and a busy compositor: the rate, the p95 and the CPU are tinted.
        let slow = history(start, 33, 60);
        let busy = CpuShown {
            compositor: Some(103.0),
            ..cpu
        };
        let full = hud_text(&view(Some(&slow), busy, start + Duration::from_secs(2)), Detail::Full);
        assert_eq!(full.head[0].colour, colour::WARN, "30 fps below 60 Hz");
        assert_eq!(full.lines[0][1].colour, colour::WARN, "p95 33 ms over 1.5 frames");
        let tinted: Vec<&str> = full.lines[3]
            .iter()
            .filter(|span| span.colour == colour::WARN)
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(tinted, ["103.0"], "only the busy compositor's CPU");

        let none = hud_text(&view(None, CpuShown::default(), start), Detail::Compact);
        assert_eq!(none.plain(), [label::NO_FRAMES]);
        let attached = HudView {
            owned: false,
            ..view(None, CpuShown::default(), start)
        };
        let lines = hud_text(&attached, Detail::Full).plain();
        assert!(
            lines.contains(&format!("cpu dk     –  {} %", label::ATTACHED)),
            "{lines:?}"
        );
    }

    /// One frame of a window whose whole area is the stream (a click-and-drag response, as the window's) with the
    /// overlay painted over it, with `events`; answers the stream's response and the overlay's rectangle.
    fn frame(ctx: &egui::Context, state: PanelState, events: Vec<egui::Event>) -> (bool, bool, Rect) {
        let start = Instant::now();
        let smooth = history(start, 16, 60);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events,
            ..egui::RawInput::default()
        };
        let mut shown = (false, false, Rect::NOTHING);
        let mut output = ctx.run_ui(input, |ui| {
            let area = ui.max_rect();
            let stream = ui.allocate_rect(area, egui::Sense::click_and_drag());
            let overlay = paint(ui.ctx(), area, state, &view(Some(&smooth), CpuShown::default(), start));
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
        assert!(compact.height() < 30.0, "compact is one short line: {compact:?}");
    }
}
