//! The stats panel: a floating, draggable, resizable panel over the first output's stream with what the devkit knows of
//! its frames, shown and hidden from the menu's *Show stats* and with Ctrl+Shift+F12 ([`crate::host::STATS_SHORTCUT`]).
//!
//! It is an `egui::Window` inside the first output's window rather than a host window of its own: Wayland gives a client
//! no way to keep a window above another (there is no always-on-top), so a separate viewport would fall behind the
//! output's window the moment that window is clicked, and it would be one more toplevel for the desktop to place. Inside
//! the window it stays over the stream, moves with it, and costs no second GL context. A press on it stays the devkit's
//! (the stream under it is not hovered), so dragging it never reaches the session.
//!
//! What it shows ([`gnoblin_devkit::stats`] has the numbers):
//!
//! - a graph of the last [`stats::GRAPH_SPAN`] of the first output's cast: the interval between the frames the window
//!   showed, and the time each took to put on screen (an upload of shared memory or a copy on the GPU), with 60 and 30
//!   frames-a-second guides;
//! - for each output: its mode, scale and logical size, how its cast reaches the window (GPU buffers or shared
//!   memory), its frame rate, the intervals' and the present times' mean, 95th percentile and longest, and the frames
//!   that arrived but were replaced before they were shown;
//! - the renderer the session draws with, the devkit's own egui pass, and the CPU of the devkit, the compositor and the
//!   whole session (each a share of one core, read from `/proc` once a second while the panel is open).
//!
//! The compositor publishes no frame timing of its own over the IPC (its draw time, presentation interval and missed
//! frames); the panel says so rather than guessing them from the cast.
//!
//! Whether it is open and where it is are kept in `$XDG_STATE_HOME/gnoblin/devkit-panel` ([`PanelMemory`]), so the
//! next run opens it where it was left.

use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use gnoblin_devkit::launch;
use gnoblin_devkit::stats::{self, CpuMeter, FrameHistory, FrameSummary, PanelMemory, PanelState, TreeMeter};

use crate::style::{self, colour};

/// How often the open panel is drawn again when nothing else repaints the window.
pub const REFRESH: Duration = Duration::from_millis(250);

/// How often the CPU is read while the panel is open.
const CPU_PERIOD: Duration = Duration::from_secs(1);

/// How often the session's processes are looked up again (a program started in it is counted from then on).
const TREE_PERIOD: Duration = Duration::from_secs(5);

/// The panel's size the first time it opens, in points.
const DEFAULT_SIZE: Vec2 = Vec2::new(430.0, 440.0);

/// The smallest the panel can be made, in points.
const MIN_SIZE: Vec2 = Vec2::new(280.0, 200.0);

/// Where the panel opens the first time, from the window's top-left corner, in points: inside the stream, under the
/// title bar.
const DEFAULT_POS: Pos2 = Pos2::new(16.0, 48.0);

/// The graph's height, in points.
const GRAPH_HEIGHT: f32 = 96.0;

/// The width of the key column of the panel's lines, in points.
const KEY_WIDTH: f32 = 78.0;

/// The graph's line of the intervals between frames.
const INTERVAL_COLOUR: Color32 = colour::TEXT;

/// The graph's line of the present times.
const PRESENT_COLOUR: Color32 = Color32::from_rgb(0x4f, 0xb6, 0xa8);

/// The fixed texts of the panel; the window's test checks the fonts have a glyph for each.
pub mod label {
    pub const TITLE: &str = "Stats";
    pub const CLOSE: &str = "Hide stats (Ctrl+Shift+F12)";
    pub const INTERVAL: &str = "frame interval";
    pub const PRESENT: &str = "present time";
    pub const NO_FRAMES: &str = "no frames yet";
    pub const GPU: &str = "dmabuf, copied on the GPU";
    pub const SHARED: &str = "shared memory, uploaded";
    pub const NO_CAST: &str = "no frame yet";
    pub const COMPOSITOR_TIMING: &str = "draw time, presentation and missed frames are not published by the session";
    pub const ATTACHED: &str = "an attached session's processes are not the devkit's to read";
    pub const CPU_NOTE: &str = "% of one core";

    /// Every text above.
    #[cfg(test)]
    pub const ALL: &[&str] = &[
        TITLE,
        CLOSE,
        INTERVAL,
        PRESENT,
        NO_FRAMES,
        GPU,
        SHARED,
        NO_CAST,
        COMPOSITOR_TIMING,
        ATTACHED,
        CPU_NOTE,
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

/// One output, as the panel shows it.
pub struct OutputView<'a> {
    pub connector: &'a str,
    pub mode: &'a str,
    pub scale: f64,
    /// The logical size, in logical pixels.
    pub logical: (u32, u32),
    pub path: Option<CastPath>,
    pub history: Option<&'a FrameHistory>,
}

/// What the panel shows this frame.
pub struct PanelView<'a> {
    pub renderer: &'a str,
    pub outputs: Vec<OutputView<'a>>,
    /// How long the devkit's last egui pass took, in milliseconds.
    pub ui_pass_ms: Option<f32>,
    /// The root process of a session the devkit started; `None` for an attached one.
    pub session_root: Option<u32>,
    pub now: Instant,
}

/// The last CPU readings.
#[derive(Clone, Copy, Debug, Default)]
struct CpuShown {
    devkit: Option<f64>,
    compositor: Option<f64>,
    session: Option<f64>,
}

/// The CPU of the devkit, the compositor and the session, read while the panel is open.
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

/// The stats panel: its kept state and the CPU readings.
pub struct StatsPanel {
    memory: PanelMemory,
    cpu: Cpu,
}

impl StatsPanel {
    /// The panel as the last run left it ([`PanelState::path`]).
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

    pub fn toggle(&mut self) {
        self.memory.toggle();
    }

    /// Shows the panel over `ctx`'s window when it is open, and keeps its state ([`Self::keep`]). Answers a line for the
    /// log when the state could not be kept.
    pub fn show(&mut self, ctx: &egui::Context, view: &PanelView<'_>) -> Option<String> {
        if self.memory.is_open() {
            self.cpu.sample(view.now, view.session_root);
            let frame = egui::Frame::window(&ctx.global_style());
            let mut window = egui::Window::new(label::TITLE)
                .id(egui::Id::unique("gnoblin-devkit-stats"))
                .title_bar(false)
                .collapsible(false)
                .resizable(true)
                .min_size(MIN_SIZE)
                .frame(frame);
            window = match self.memory.state().rect {
                Some([x, y, width, height]) => window
                    .default_pos(Pos2::new(x, y))
                    .default_size(Vec2::new(width, height)),
                None => window.default_pos(DEFAULT_POS).default_size(DEFAULT_SIZE),
            };
            let mut close = false;
            if let Some(shown) = window.show(ctx, |ui| close = contents(ui, view, &self.cpu.shown)) {
                let rect = shown.response.rect;
                self.memory.moved([rect.min.x, rect.min.y, rect.width(), rect.height()]);
            }
            if close {
                self.memory.set_open(false);
            }
            ctx.request_repaint_after(REFRESH);
        }
        self.keep(ctx)
    }

    /// Writes the panel's state once it settled: when it changed and no button is held (not in the middle of a drag).
    /// Answers a line for the log when it could not be written.
    pub fn keep(&mut self, ctx: &egui::Context) -> Option<String> {
        if ctx.input(|input| input.pointer.any_down()) {
            return None;
        }
        self.memory.save().err()
    }
}

/// The panel's contents. Answers whether its close button was clicked.
fn contents(ui: &mut egui::Ui, view: &PanelView<'_>, cpu: &CpuShown) -> bool {
    ui.spacing_mut().item_spacing = Vec2::new(8.0, 2.0);
    let close = title(ui);
    let first = view.outputs.first();
    graph(ui, first.and_then(|output| output.history), view.now);
    legend(ui);
    ui.add_space(4.0);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for output in &view.outputs {
            output_lines(ui, output);
            ui.add_space(4.0);
        }
        line(ui, "renderer", view.renderer, colour::TEXT);
        match view.ui_pass_ms {
            Some(ms) => line(ui, "devkit pass", &format!("{ms:.2} ms of CPU a frame"), colour::TEXT),
            None => line(ui, "devkit pass", "–", colour::TEXT_BACKDROP),
        }
        let share = |value: Option<f64>| value.map_or_else(|| "–".to_owned(), |value| format!("{value:.1} %"));
        line(ui, "CPU devkit", &share(cpu.devkit), colour::TEXT);
        if view.session_root.is_some() {
            line(ui, "compositor", &share(cpu.compositor), colour::TEXT);
            line(ui, "session", &share(cpu.session), colour::TEXT);
            line(ui, "", label::CPU_NOTE, colour::TEXT_BACKDROP);
        } else {
            line(ui, "session", label::ATTACHED, colour::TEXT_BACKDROP);
        }
        line(ui, "compositor", label::COMPOSITOR_TIMING, colour::TEXT_BACKDROP);
    });
    close
}

/// The panel's title row, which drags the panel like the rest of it: the title and a close button. Answers whether the
/// close button was clicked.
fn title(ui: &mut egui::Ui) -> bool {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), style::LINE_HEIGHT + 2.0),
        Sense::hover(),
    );
    let painter = ui.painter();
    painter.text(
        Pos2::new(rect.min.x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label::TITLE,
        egui::FontId::proportional(style::TEXT_SIZE),
        colour::TEXT,
    );
    let button = Rect::from_center_size(Pos2::new(rect.max.x - 10.0, rect.center().y), Vec2::splat(20.0));
    let response = ui
        .interact(button, ui.scope_id().with("stats-close"), Sense::click())
        .on_hover_text(label::CLOSE);
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(button, 0.0, colour::PRESSED);
    } else if response.hovered() {
        ui.painter().rect_filled(button, 0.0, colour::HOVER);
    }
    style::paint_close(ui.painter(), button.center(), colour::TEXT);
    response.clicked()
}

/// The graph of `history`'s last [`stats::GRAPH_SPAN`]: the frame intervals and the present times, newest at the right.
fn graph(ui: &mut egui::Ui, history: Option<&FrameHistory>, now: Instant) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), GRAPH_HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, colour::FIELD);
    let Some(history) = history.filter(|history| !history.samples().is_empty()) else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label::NO_FRAMES,
            egui::FontId::proportional(style::HEADER_SIZE),
            colour::TEXT_BACKDROP,
        );
        return;
    };
    let longest = history
        .samples()
        .iter()
        .filter_map(|sample| sample.interval_ms)
        .fold(0.0_f32, f32::max);
    let top = graph_top(longest);
    let y = |ms: f32| rect.max.y - (ms.min(top) / top) * (rect.height() - 4.0) - 1.0;
    let right = history.elapsed(now).as_secs_f32();
    let span = stats::GRAPH_SPAN.as_secs_f32();
    let x = |at: Duration| rect.max.x - (right - at.as_secs_f32()) / span * rect.width();
    // The 60 and 30 frames-a-second guides; a label too close to the one above it (a tall graph squeezes them) is left
    // out, the line stays.
    let mut last_label = f32::INFINITY;
    for (ms, text) in [(1000.0 / 60.0, "60 fps"), (1000.0 / 30.0, "30 fps")] {
        if ms < top {
            let line_y = y(ms).round() + 0.5;
            painter.hline(rect.x_range(), line_y, Stroke::new(1.0, colour::LINE));
            if last_label - line_y >= 11.0 {
                painter.text(
                    Pos2::new(rect.min.x + 3.0, line_y - 1.0),
                    egui::Align2::LEFT_BOTTOM,
                    text,
                    egui::FontId::proportional(10.0),
                    colour::TEXT_BACKDROP,
                );
                last_label = line_y;
            }
        }
    }
    painter.text(
        Pos2::new(rect.max.x - 3.0, rect.min.y + 2.0),
        egui::Align2::RIGHT_TOP,
        format!("{top:.0} ms"),
        egui::FontId::proportional(10.0),
        colour::TEXT_BACKDROP,
    );
    let intervals: Vec<Pos2> = history
        .samples()
        .iter()
        .filter_map(|sample| sample.interval_ms.map(|ms| Pos2::new(x(sample.at), y(ms))))
        .collect();
    let presents: Vec<Pos2> = history
        .samples()
        .iter()
        .map(|sample| Pos2::new(x(sample.at), y(sample.present_ms)))
        .collect();
    painter.line(presents, Stroke::new(1.0, PRESENT_COLOUR));
    painter.line(intervals, Stroke::new(1.0, INTERVAL_COLOUR));
}

/// The graph's top, in milliseconds: the first of 40, 70, 100 and 250 above the longest interval, so a 60 or 30 frames
/// a second cast has room above its line and one long stall does not flatten the rest.
#[must_use]
pub fn graph_top(longest_ms: f32) -> f32 {
    [40.0, 70.0, 100.0]
        .into_iter()
        .find(|top| longest_ms < *top)
        .unwrap_or(250.0)
}

/// The graph's legend.
fn legend(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        for (colour, text) in [(INTERVAL_COLOUR, label::INTERVAL), (PRESENT_COLOUR, label::PRESENT)] {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, style::LINE_HEIGHT), Sense::hover());
            ui.painter()
                .hline(rect.x_range(), rect.center().y.round() + 0.5, Stroke::new(1.5, colour));
            ui.label(
                egui::RichText::new(text)
                    .size(style::HEADER_SIZE)
                    .color(colour::TEXT_BACKDROP),
            );
        }
    });
}

/// One output's lines.
fn output_lines(ui: &mut egui::Ui, output: &OutputView<'_>) {
    line(
        ui,
        output.connector,
        &format!("{} px · scale {:.2}", output.mode, output.scale),
        colour::TEXT,
    );
    line(
        ui,
        "logical",
        &format!("{} × {}", output.logical.0, output.logical.1),
        colour::TEXT,
    );
    line(
        ui,
        "cast",
        output.path.map_or(label::NO_CAST, CastPath::label),
        colour::TEXT,
    );
    match output.history.and_then(FrameHistory::summary) {
        Some(summary) => {
            let (rate, present) = summary_lines(&summary);
            line(ui, "frames", &rate, colour::TEXT);
            line(ui, "present", &present, colour::TEXT);
        }
        None => line(ui, "frames", label::NO_FRAMES, colour::TEXT_BACKDROP),
    }
}

/// A summary's two lines: the rate and intervals, and the present times and the frames never shown.
#[must_use]
pub fn summary_lines(summary: &FrameSummary) -> (String, String) {
    (
        format!(
            "{:.1} fps · interval {:.1} / {:.1} / {:.1} ms",
            summary.fps, summary.interval.mean, summary.interval.p95, summary.interval.max
        ),
        format!(
            "{:.2} / {:.2} / {:.2} ms · {} not shown",
            summary.present.mean, summary.present.p95, summary.present.max, summary.skipped
        ),
    )
}

/// A line of the panel: a key in the key column and a value, cut to the panel's width (whole under the pointer).
fn line(ui: &mut egui::Ui, key: &str, value: &str, colour: Color32) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(KEY_WIDTH, style::LINE_HEIGHT), Sense::hover());
        let key_galley = ui.painter().layout_job({
            let mut job = egui::text::LayoutJob::simple_singleline(
                key.to_owned(),
                egui::FontId::proportional(style::TEXT_SIZE),
                colour::TEXT_BACKDROP,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(KEY_WIDTH - 4.0);
            job
        });
        ui.painter().galley(
            Pos2::new(rect.min.x, rect.center().y - key_galley.size().y / 2.0).round(),
            key_galley,
            colour::TEXT_BACKDROP,
        );
        ui.add(egui::Label::new(egui::RichText::new(value).size(style::TEXT_SIZE).color(colour)).truncate());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_graph_top_leaves_room_above_the_longest_interval() {
        assert_eq!(graph_top(0.0), 40.0);
        assert_eq!(graph_top(16.7), 40.0);
        assert_eq!(graph_top(33.4), 40.0);
        assert_eq!(graph_top(45.0), 70.0);
        assert_eq!(graph_top(99.0), 100.0);
        assert_eq!(graph_top(1500.0), 250.0, "a stall is cut at the top");
    }

    #[test]
    fn a_summary_reads_as_rate_intervals_present_times_and_frames_not_shown() {
        let summary = FrameSummary {
            frames: 600,
            fps: 59.94,
            interval: stats::Spread {
                mean: 16.68,
                p95: 17.9,
                max: 33.4,
            },
            present: stats::Spread {
                mean: 0.412,
                p95: 0.9,
                max: 2.25,
            },
            skipped: 3,
        };
        let (rate, present) = summary_lines(&summary);
        assert_eq!(rate, "59.9 fps · interval 16.7 / 17.9 / 33.4 ms");
        assert_eq!(present, "0.41 / 0.90 / 2.25 ms · 3 not shown");
    }

    #[test]
    fn the_panel_opens_where_it_was_left_and_keeps_its_place_through_frames() {
        let home = tempfile::tempdir().expect("a temporary directory");
        let path = home.path().join("devkit-panel");
        PanelState {
            open: true,
            rect: Some([120.0, 90.0, 360.0, 260.0]),
        }
        .save(&path)
        .expect("saved");
        let mut panel = StatsPanel {
            memory: PanelMemory::load(Some(path.clone())),
            cpu: Cpu::default(),
        };
        let ctx = egui::Context::default();
        crate::style::apply(&ctx);
        let start = Instant::now();
        let mut history = FrameHistory::new(start);
        for frame in 1..=30_u64 {
            history.record(
                start + Duration::from_millis(frame * 16),
                Duration::from_micros(500),
                frame,
            );
        }
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let view = PanelView {
                    renderer: "OpenGL ES",
                    outputs: vec![OutputView {
                        connector: "HEADLESS-1",
                        mode: "1280x800@60.000",
                        scale: 1.0,
                        logical: (1280, 800),
                        path: Some(CastPath::Gpu),
                        history: Some(&history),
                    }],
                    ui_pass_ms: Some(0.8),
                    session_root: None,
                    now: start + Duration::from_millis(500),
                };
                assert_eq!(panel.show(ui.ctx(), &view), None);
            });
            output.textures_delta.clear();
        }
        assert_eq!(
            panel.memory.state().rect,
            Some([120.0, 90.0, 360.0, 260.0]),
            "drawn where it was left, at the size it had"
        );
        panel.toggle();
        assert!(!panel.is_open());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let view = PanelView {
                renderer: "",
                outputs: Vec::new(),
                ui_pass_ms: None,
                session_root: None,
                now: start,
            };
            assert_eq!(panel.show(ui.ctx(), &view), None);
        });
        output.textures_delta.clear();
        assert!(!PanelState::load(&path).open, "closing it is kept");
    }
}
