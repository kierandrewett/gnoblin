//! The stats overlay, after a debug screen: plain lines of monospace text, each on a tight dark translucent strip of its
//! own with a light shadow, and charts with proper axes. No frame, no titles; colour only in the charts and in a bad
//! value (yellow, or red when worse).
//!
//! The overlay is a set of panels ([`Panel`]) in six slots ([`Slot`]): the four corners and the middle of the left and
//! right edges. [`Layout`] says which panels are shown and where; the Stats menu changes it and the devkit keeps it. A
//! slot stacks its panels in the order [`Panel::ALL`] gives (top slots grow down, bottom slots grow up, middle slots are
//! centred), and [`arrange`] keeps panels from overlapping. The panels, with where [`Layout::default`] puts them:
//!
//! - Top left, the session, the output, the configuration and the plugins. The session is `Gnoblin devkit <version>`;
//!   `58 fps  16.6 ms` (the frames the window showed in the last second, then their mean interval over the last two
//!   seconds, worked out only while frames arrive at [`stats::ACTIVE_RATE`] a second or more and kept with its age
//!   afterwards); `draw 0.92 ms  show 0.65 ms` (the compositor's mean draw time over the last period it published, the
//!   IPC `output` object's `frame_*`, and what putting a frame on screen took the window); `missed 2 / 1200` (frames
//!   presented a refresh late, of all it presented). The output is its two lines ([`gnoblin_client::display`]). The
//!   configuration ([`config_lines`]) is `Config: ~/.config/gnoblin/devkit.kdl`, `rev 4  reloaded 12 s ago` and
//!   `0 problems`. The plugins ([`plugin_lines`]) are `Plugins: 7 loaded  1 off  0 failed` and a line for each plugin
//!   with its state, in two columns when there are more than [`PLUGIN_ROWS`]. The session thread reads both once a
//!   [`gnoblin_devkit::status::POLL`] while the overlay is shown ([`gnoblin_devkit::status`]).
//! - Top right, right-aligned: the renderer (`Renderer:`, `GPU:` and `Driver:` as the session reports them,
//!   `renderer_*`); the CPU and memory (`CPU: 18% compositor  9% devkit`, shares of one core, and
//!   `Mem: 312 MB compositor  85 MB devkit`, resident memory, read from `/proc` once a second while the overlay is
//!   shown); `Frames:` how frames reach the window; `Input grabbed`, or `Input grab refused` in yellow, while *Grab
//!   input* is on ([`stats::Grab`]).
//! - Bottom left, the frame-time chart: one bar per frame the window showed, newest at the right, green on time,
//!   yellow a refresh late, red two or more late ([`lateness`]), grey for a gap of a still session; lines at the
//!   refresh's frame time and twice it, labelled `60 FPS` and `30 FPS` from the output's real refresh; `min`, `avg`
//!   and `max` above.
//! - Bottom right, the compositor's CPU over the last minute, one bar a reading, styled the same, with lines at 50 %
//!   and 100 % of a core.
//!
//! The panels that are off until the Stats menu switches them on:
//!
//! - GPU memory of the output ([`gpu_memory_lines`]): the compositor's and the clients' memory against the budget, what
//!   the targets, scratch, views, staging and capture take, and the evictions and refusals.
//! - The focused window ([`focused_window_lines`]), the session's counts ([`counts_line`]) and the plugin thread
//!   ([`plugin_thread_lines`]), and the pointer and keyboard ([`input_lines`]), from the session's `window`, `session`,
//!   `plugin_host` and `seat` objects.
//! - The host's GPU ([`host_gpu_line`]): busy share, video memory and temperature, each where the driver publishes it.
//! - The leak watch ([`leak_lines`]): the compositor's resident memory over ten minutes as a chart, its open files and
//!   threads, and the plugin libraries retired and still mapped.
//! - The last warnings and errors of the session's log ([`log_lines`]).
//! - The compositor's draw time, a bar for each period it published, against the refresh period.
//! - The plugins in short ([`compact_plugin_lines`]): the counts and the plugins that are off, failed or degraded.
//!
//! A value that is not known is not shown, and a panel with nothing known is absent. It is an overlay, not a window: it
//! is painted on a layer of its own above the stream after the stream has taken its input and allocates no widget, so a
//! press, a scroll or a key over it goes to the session as if it were not there. *Show stats* in the menu and
//! Ctrl+Shift+F12 show and hide all of it; that and the layout are kept in `$XDG_STATE_HOME/gnoblin/devkit-state`
//! ([`stats::DevkitMemory`], which the window keeps).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, FontId, Galley, Pos2, Rect, Stroke, Vec2};
use gnoblin_client::wire::PluginRow;
use gnoblin_devkit::figures::{
    self, FocusedWindow, GpuMemory, HostGpu, LeakFigures, LogEntry, LogLevel, PluginHost, Seat, SessionCounts,
};
use gnoblin_devkit::launch;
use gnoblin_devkit::layout::{Edge, Layout, Panel, Slot};
use gnoblin_devkit::link::SessionFigures;
use gnoblin_devkit::stats::{self, CompositorFrames, CpuMeter, FrameHistory, Grab, RendererReport};
use gnoblin_devkit::status::{PluginState, SessionStatus};

/// How often the CPU and memory are read while the overlay is shown.
const CPU_PERIOD: Duration = Duration::from_secs(1);

/// How often the shown overlay is drawn again when nothing else repaints the window: what it shows without a new frame
/// changes no more often (the CPU and memory readings, ages in whole seconds), and every pass draws the whole window.
pub const REFRESH: Duration = CPU_PERIOD;

/// How often the compositor is looked for again among the session's processes.
const TREE_PERIOD: Duration = Duration::from_secs(5);

/// How many CPU readings the CPU chart keeps: a minute.
const CPU_HISTORY: usize = 60;

/// How often the compositor's resident memory is kept for the leak watch.
const LEAK_PERIOD: Duration = Duration::from_secs(5);

/// How many memory readings the leak watch keeps: ten minutes at [`LEAK_PERIOD`].
const LEAK_HISTORY: usize = 120;

/// How many readings of the compositor's draw time the draw chart keeps.
pub const DRAW_HISTORY: usize = 120;

/// How many warnings and errors of the log the log panel shows.
pub const LOG_ENTRIES: usize = 5;

/// How many characters a log line is cut to.
const LOG_WIDTH: usize = 72;

/// A plugin-thread turn this long is past the compositor's callback budget (2 s), where the plugin earns a strike; half
/// of it is yellow.
const TURN_BUDGET_MS: f64 = 2000.0;

/// The strikes within the strike window at which the plugin host degrades a plugin.
const STRIKES_DEGRADE: u64 = 3;

/// Figures older than this are marked with their age.
const STALE: Duration = Duration::from_secs(1);

/// A frame interval at least this long is a gap between pictures of a still session, not a frame time: the interval
/// at [`stats::ACTIVE_RATE`] frames a second, in milliseconds.
#[allow(clippy::cast_precision_loss)]
const IDLE_MS: f32 = 1000.0 / stats::ACTIVE_RATE as f32;

/// How many plugins the overlay lists down one column; more are listed down two.
pub const PLUGIN_ROWS: usize = 6;

/// The room between the two columns of plugins, in characters.
const PLUGIN_GAP: usize = 4;

/// How long the session shows no new frame before the overlay says `idle` instead of a frame rate.
const IDLE_AFTER: Duration = Duration::from_secs(2);

/// The fewest characters a problem's line is cut to; it is otherwise as wide as the output's lines.
const NOTE_WIDTH: usize = 40;

/// The overlay's colours.
pub mod tint {
    use eframe::egui::Color32;

    /// A line's strip: near black at 80 % (premultiplied), so the text reads over a white picture too.
    pub const STRIP: Color32 = Color32::from_rgba_premultiplied(10, 10, 11, 204);
    /// A value.
    pub const TEXT: Color32 = Color32::from_rgb(0xe0, 0xe0, 0xe0);
    /// A label, a unit or a qualifier, so values stand out from them.
    pub const LABEL: Color32 = Color32::from_rgb(0x9a, 0x9a, 0x9a);
    /// The text's shadow, a point down and right: black at 60 %.
    pub const SHADOW: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 153);
    /// A chart's background: near black at 66 %.
    pub const CHART: Color32 = Color32::from_rgba_premultiplied(10, 10, 12, 168);
    /// A chart's guide lines: white at 55 %.
    pub const GUIDE: Color32 = Color32::from_rgba_premultiplied(140, 140, 140, 140);
    /// On time, a light load.
    pub const GOOD: Color32 = Color32::from_rgb(0x55, 0xdd, 0x55);
    /// A refresh late, a busy core.
    pub const WARN: Color32 = Color32::from_rgb(0xff, 0xee, 0x55);
    /// Two or more refreshes late, a core nearly full.
    pub const BAD: Color32 = Color32::from_rgb(0xff, 0x55, 0x55);
    /// A gap of a still session in the frame chart.
    pub const IDLE: Color32 = Color32::from_rgba_premultiplied(90, 90, 92, 140);
    /// A slot of the CPU chart with no reading yet: white at 5 %.
    pub const EMPTY: Color32 = Color32::from_rgba_premultiplied(13, 13, 13, 13);
}

/// The fixed texts of the overlay; the window's test checks the fonts have a glyph for each.
pub mod label {
    pub const DEVKIT: &str = "Gnoblin devkit ";
    pub const FPS: &str = " fps";
    pub const MS: &str = " ms";
    pub const AGO: &str = " s ago)";
    pub const DRAW: &str = "draw ";
    pub const SHOW: &str = "show ";
    pub const MISSED: &str = "missed ";
    pub const OF: &str = " / ";
    pub const RENDERER: &str = "Renderer: ";
    pub const GPU: &str = "GPU: ";
    pub const DRIVER: &str = "Driver: ";
    pub const CPU: &str = "CPU: ";
    pub const MEM: &str = "Mem: ";
    pub const MB: &str = " MB";
    pub const COMPOSITOR: &str = " compositor";
    pub const DEVKIT_PROCESS: &str = " devkit";
    pub const FRAMES: &str = "Frames: ";
    pub const GPU_BUFFERS: &str = "GPU buffers (dmabuf)";
    pub const MEMORY: &str = "memory";
    pub const MIN: &str = " min";
    pub const AVG: &str = " avg";
    pub const MAX: &str = " max";
    pub const FPS_GUIDE: &str = " FPS";
    pub const CPU_GUIDE: &str = "% CPU";
    pub const CONFIG: &str = "Config: ";
    pub const REV: &str = "rev ";
    pub const RELOADED: &str = "  reloaded ";
    pub const SECONDS: &str = " s";
    pub const MINUTES: &str = " min";
    pub const HOURS: &str = " h";
    pub const SINCE: &str = " ago";
    pub const PROBLEM: &str = " problem";
    pub const PROBLEMS: &str = " problems";
    pub const REFUSED: &str = "refused";
    pub const PLUGINS: &str = "Plugins: ";
    pub const LOADED: &str = " loaded";
    pub const OFF: &str = " off";
    pub const FAILED: &str = " failed";
    /// Before each plugin's line.
    pub const INDENT: &str = "  ";
    pub const IDLE: &str = "idle";
    pub const MORE: &str = " more";
    pub const ELLIPSIS: &str = "…";
    pub const GPU_MEMORY: &str = "GPU memory: ";
    pub const OF_BUDGET: &str = " of ";
    pub const IN_USE: &str = " in use";
    pub const TARGETS: &str = "targets ";
    pub const SCRATCH: &str = "scratch ";
    pub const CAPTURE: &str = "capture ";
    pub const VIEWS: &str = "views ";
    pub const STAGING: &str = "staging ";
    pub const CLIENTS_MEMORY: &str = "clients ";
    pub const EVICTED: &str = "evicted ";
    pub const REFUSED_COUNT: &str = "refused ";
    pub const FOCUS: &str = "Focus: ";
    pub const NO_APP_ID: &str = "(no app id)";
    pub const WAYLAND: &str = "Wayland";
    pub const X11: &str = "X11";
    pub const COMMITS: &str = " commits/s";
    pub const UNRESPONSIVE: &str = "unresponsive";
    pub const WINDOWS: &str = "Windows ";
    pub const CLIENTS: &str = "Clients ";
    pub const LAYERS: &str = "Layers ";
    pub const POPUPS: &str = "Popups ";
    pub const PLUGIN_THREAD: &str = "Plugin thread: ";
    pub const LONGEST: &str = " longest";
    pub const STRIKES: &str = "strikes: ";
    pub const NO_STRIKES: &str = "no strikes";
    pub const POINTER: &str = "Pointer: ";
    pub const OVER: &str = "  over ";
    pub const NOTHING: &str = "nothing";
    pub const KEYBOARD: &str = "Keyboard: ";
    pub const HOST_GPU: &str = "Host GPU: ";
    pub const BUSY: &str = "% busy";
    pub const VRAM: &str = "VRAM ";
    pub const DEGREES: &str = " °C";
    pub const LEAK_MEMORY: &str = "Compositor: ";
    pub const LEAK_IN: &str = " in ";
    pub const FILES: &str = "files ";
    pub const THREADS: &str = "threads ";
    pub const RETIRED: &str = "retired libs ";
    pub const WARN_LEVEL: &str = "WARN";
    pub const ERROR_LEVEL: &str = "ERROR";
    pub const KB: &str = " KB";
    pub const GB: &str = " GB";
    pub const BYTES: &str = " B";

    /// Every text above.
    #[cfg(test)]
    pub const ALL: &[&str] = &[
        DEVKIT,
        FPS,
        MS,
        AGO,
        DRAW,
        SHOW,
        MISSED,
        OF,
        RENDERER,
        GPU,
        DRIVER,
        CPU,
        MEM,
        MB,
        COMPOSITOR,
        DEVKIT_PROCESS,
        FRAMES,
        GPU_BUFFERS,
        MEMORY,
        MIN,
        AVG,
        MAX,
        FPS_GUIDE,
        CPU_GUIDE,
        CONFIG,
        REV,
        RELOADED,
        SECONDS,
        MINUTES,
        HOURS,
        SINCE,
        PROBLEM,
        PROBLEMS,
        REFUSED,
        PLUGINS,
        LOADED,
        OFF,
        FAILED,
        INDENT,
        IDLE,
        MORE,
        ELLIPSIS,
        GPU_MEMORY,
        OF_BUDGET,
        IN_USE,
        TARGETS,
        SCRATCH,
        CAPTURE,
        VIEWS,
        STAGING,
        CLIENTS_MEMORY,
        EVICTED,
        REFUSED_COUNT,
        FOCUS,
        NO_APP_ID,
        WAYLAND,
        X11,
        COMMITS,
        UNRESPONSIVE,
        WINDOWS,
        CLIENTS,
        LAYERS,
        POPUPS,
        PLUGIN_THREAD,
        LONGEST,
        STRIKES,
        NO_STRIKES,
        POINTER,
        OVER,
        NOTHING,
        KEYBOARD,
        HOST_GPU,
        BUSY,
        VRAM,
        DEGREES,
        LEAK_MEMORY,
        LEAK_IN,
        FILES,
        THREADS,
        RETIRED,
        WARN_LEVEL,
        ERROR_LEVEL,
        KB,
        GB,
        BYTES,
    ];
}

/// How an output's frames reach the window over the devkit link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePath {
    /// The session's GPU buffers (dmabufs), copied into the window's texture on the GPU.
    Gpu,
    /// A memory file of the frame's bytes, uploaded to the window's texture.
    Memory,
}

impl FramePath {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Gpu => label::GPU_BUFFERS,
            Self::Memory => label::MEMORY,
        }
    }
}

/// The last CPU and memory readings: shares of one core in percent, resident memory in KiB; and what the leak watch and
/// the host GPU panel read from the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuShown {
    pub devkit: Option<f64>,
    pub compositor: Option<f64>,
    pub devkit_kib: Option<u64>,
    pub compositor_kib: Option<u64>,
    /// The compositor's shares of the last minute, oldest first, one a reading.
    pub compositor_history: Vec<f64>,
    /// The compositor's resident memory in KiB, oldest first, one a [`LEAK_PERIOD`]: the last ten minutes.
    pub memory_history: Vec<u64>,
    /// The compositor's open files and threads, while the leak watch is shown.
    pub leak: LeakFigures,
    /// The host GPU's figures, while its panel is shown and the driver has any.
    pub host_gpu: Option<HostGpu>,
}

/// What the overlay of one output shows this frame.
pub struct HudView<'a> {
    /// The output's two lines ([`gnoblin_client::display`]).
    pub output: [String; 2],
    /// The output mode's refresh rate, in whole hertz, when the mode names one.
    pub refresh: Option<u32>,
    pub history: Option<&'a FrameHistory>,
    pub path: Option<FramePath>,
    pub cpu: &'a CpuShown,
    pub now: Instant,
    /// The compositor's own frame figures for the output, once it presented frames.
    pub frames: Option<CompositorFrames>,
    /// What draws the output, once the session reported it.
    pub renderer: Option<&'a RendererReport>,
    /// The session's configuration and plugins, as the session thread last read them.
    pub status: &'a SessionStatus,
    /// The home directory, which a configuration path under it is written from as `~`.
    pub home: Option<&'a Path>,
    /// Whether the devkit started the session asking for a GPU renderer (automatic, GLES or Vulkan), so software
    /// drawing is a fallback.
    pub gpu_asked: bool,
    /// What *Grab input* came to.
    pub grab: Grab,
    /// Which panels are shown, and where.
    pub layout: &'a Layout,
    /// The compositor's GPU memory on the output.
    pub gpu_memory: Option<GpuMemory>,
    /// What the session says of the focused window, its counts, the plugin thread and the seat.
    pub figures: &'a SessionFigures,
    /// The compositor's mean draw time over each period it published for the output, oldest first, in milliseconds.
    pub draw_history: &'a [f32],
    /// The last warnings and errors of the session's log, oldest first.
    pub log: &'a [LogEntry],
}

/// What a value's colour says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// A value with nothing to say about it: light.
    Plain,
    /// A label, a unit or a qualifier: grey.
    Key,
    /// On time, a light load: light as a value, green in a chart.
    Good,
    /// A refresh late, a busy core: yellow.
    Warn,
    /// Two or more refreshes late, a full budget: red.
    Bad,
}

impl Tone {
    /// The colour of text of this tone: light for a value, grey for a label, yellow or red only when bad.
    #[must_use]
    pub fn colour(self) -> Color32 {
        match self {
            Self::Plain | Self::Good => tint::TEXT,
            Self::Key => tint::LABEL,
            Self::Warn => tint::WARN,
            Self::Bad => tint::BAD,
        }
    }

    /// The colour of a chart bar of this tone.
    #[must_use]
    pub fn bar(self) -> Color32 {
        match self {
            Self::Plain | Self::Key | Self::Good => tint::GOOD,
            Self::Warn => tint::WARN,
            Self::Bad => tint::BAD,
        }
    }
}

/// How late a frame interval of `ms` is on an output that refreshes every `period` milliseconds, for a bar of the frame
/// chart: on time up to a quarter of a period past one refresh, a refresh late up to a quarter past two, later than
/// that after. A single interval jitters around the period, so a bar gets a quarter period of room where the mean
/// ([`frame_time`]) gets none. Plain when the refresh is not known.
#[must_use]
pub fn lateness(ms: f64, period: Option<f64>) -> Tone {
    match period {
        None => Tone::Plain,
        Some(period) if ms <= period * 1.25 => Tone::Good,
        Some(period) if ms <= period * 2.25 => Tone::Warn,
        Some(_) => Tone::Bad,
    }
}

/// The mean frame time `ms` against the refresh `period`: yellow over one period, red over two. The mean of a session
/// that keeps pace is the period itself, give or take the clocks' rounding, so one period gets 1 % of room.
#[must_use]
pub fn frame_time(ms: f64, period: Option<f64>) -> Tone {
    match period {
        Some(period) if ms > period * 2.0 => Tone::Bad,
        Some(period) if ms > period * 1.01 => Tone::Warn,
        _ => Tone::Plain,
    }
}

/// A time the compositor or the window spends on a frame, `ms`, against the refresh `period`: yellow over half of it,
/// red over all of it.
#[must_use]
pub fn budget(ms: f64, period: Option<f64>) -> Tone {
    match period {
        Some(period) if ms > period => Tone::Bad,
        Some(period) if ms > period * 0.5 => Tone::Warn,
        _ => Tone::Plain,
    }
}

/// The new frames a second, `rate`, against the output's `refresh`: yellow below the refresh less one, red below half
/// of it, but only while the session is drawing (`drawing`: frames arrive at [`stats::ACTIVE_RATE`] a second or more).
/// The session sends a frame only when the picture changed, so a still desktop's low count is not a problem.
#[must_use]
pub fn frame_rate(rate: usize, refresh: Option<u32>, drawing: bool) -> Tone {
    #[allow(clippy::cast_precision_loss)]
    let rate = rate as f64;
    match refresh.map(f64::from) {
        Some(refresh) if drawing && rate < refresh / 2.0 => Tone::Bad,
        Some(refresh) if drawing && rate < refresh - 1.0 => Tone::Warn,
        _ => Tone::Plain,
    }
}

/// A duration in milliseconds at the precision its size warrants, at most five characters: `0.80`, `16.7`, `250`.
#[must_use]
pub fn millis(ms: f64) -> String {
    if ms < 10.0 {
        format!("{ms:.2}")
    } else if ms < 100.0 {
        format!("{ms:.1}")
    } else {
        format!("{ms:.0}")
    }
}

/// A run of a line: its text and what its colour says.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub tone: Tone,
}

fn plain(text: impl Into<String>) -> Run {
    Run {
        text: text.into(),
        tone: Tone::Plain,
    }
}

fn key(text: impl Into<String>) -> Run {
    Run {
        text: text.into(),
        tone: Tone::Key,
    }
}

/// An output's line in runs, space for space: its words (`scale`, `logical`, …) as labels, the rest as values.
fn output_runs(line: &str) -> Line {
    let mut runs = Line::new();
    let mut rest = line;
    while !rest.is_empty() {
        let space = rest.starts_with(' ');
        let end = rest.find(|c: char| (c == ' ') != space).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        runs.push(if space || word.chars().all(|c| c.is_ascii_lowercase()) {
            key(word)
        } else {
            plain(word)
        });
        rest = after;
    }
    runs
}

/// A value whose colour says whether it is bad: only yellow and red show.
fn toned(text: impl Into<String>, tone: Tone) -> Run {
    Run {
        text: text.into(),
        tone: if tone == Tone::Good { Tone::Plain } else { tone },
    }
}

/// A line of text: its runs.
pub type Line = Vec<Run>;

/// One part of a panel: lines of text, or a chart.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Lines(Vec<Line>),
    Chart(Chart),
}

/// One panel's contents: its blocks, top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelBody {
    pub panel: Panel,
    pub blocks: Vec<Block>,
}

/// The overlay's panels that are shown and have something to show, in the order of [`Panel::ALL`].
#[derive(Clone, Debug, PartialEq)]
pub struct Hud {
    pub panels: Vec<PanelBody>,
}

impl Hud {
    /// The body of `panel`, when it is shown and has something to show.
    #[must_use]
    pub fn body(&self, panel: Panel) -> Option<&PanelBody> {
        self.panels.iter().find(|body| body.panel == panel)
    }
}

#[cfg(test)]
impl Hud {
    /// The text lines of `panel` as plain text; empty for a panel that is not shown.
    #[must_use]
    pub fn lines_of(&self, panel: Panel) -> Vec<String> {
        self.body(panel).map_or_else(Vec::new, |body| {
            body.blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Lines(lines) => Some(lines),
                    Block::Chart(_) => None,
                })
                .flatten()
                .map(|line| line.iter().map(|run| run.text.as_str()).collect())
                .collect()
        })
    }

    /// The text of the panels of the default top left slot, then of the default top right slot, as plain text: the
    /// overlay's two columns before it had slots.
    #[must_use]
    pub fn plain(&self) -> (Vec<String>, Vec<String>) {
        let column =
            |panels: &[Panel]| -> Vec<String> { panels.iter().flat_map(|panel| self.lines_of(*panel)).collect() };
        let layout = Layout::default();
        (
            column(&layout.stack(Slot::TopLeft)),
            column(&layout.stack(Slot::TopRight)),
        )
    }

    /// Every run of text with `tone`, panel by panel in order.
    #[must_use]
    pub fn toned(&self, tone: Tone) -> Vec<&str> {
        self.panels
            .iter()
            .flat_map(|body| &body.blocks)
            .filter_map(|block| match block {
                Block::Lines(lines) => Some(lines),
                Block::Chart(_) => None,
            })
            .flatten()
            .flatten()
            .filter(|run| run.tone == tone)
            .map(|run| run.text.as_str())
            .collect()
    }
}

/// A time that passed, at the unit its size warrants: `12` and ` s` up to a minute, then minutes, then hours.
#[must_use]
pub fn since(passed: Duration) -> (String, &'static str) {
    let seconds = passed.as_secs();
    match seconds {
        0..60 => (seconds.to_string(), label::SECONDS),
        60..3600 => ((seconds / 60).to_string(), label::MINUTES),
        _ => ((seconds / 3600).to_string(), label::HOURS),
    }
}

/// `path` as the overlay writes it: from `~` when it lies under `home`.
#[must_use]
pub fn shown_path(path: &Path, home: Option<&Path>) -> String {
    let under = home
        .filter(|home| home.is_absolute() && home.parent().is_some())
        .and_then(|home| path.strip_prefix(home).ok());
    match under {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The session's configuration, each line only when it was read: `Config: <file>`; `rev 4`, then `  reloaded 12 s ago`
/// once the devkit saw the revision change; `2 problems`, yellow with any problem and red, with `refused`, when the
/// files left no document, so the session refused the file and kept the revision in force. Under it, the first
/// problems ([`gnoblin_devkit::status::NOTES`]), each `  config.kdl:12 what is wrong` cut to `width` characters, and
/// `  +2 more` for the rest.
#[must_use]
pub fn config_lines(status: &SessionStatus, now: Instant, home: Option<&Path>, width: usize) -> Vec<Line> {
    let mut lines = Vec::new();
    if let Some(path) = &status.config {
        lines.push(vec![key(label::CONFIG), plain(shown_path(path, home))]);
    }
    if let Some(revision) = status.revision {
        let mut line = vec![key(label::REV), plain(revision.to_string())];
        if let Some(at) = status.reloaded {
            let (value, unit) = since(now.saturating_duration_since(at));
            line.extend([
                key(label::RELOADED),
                plain(value),
                key(format!("{unit}{}", label::SINCE)),
            ]);
        }
        lines.push(line);
    }
    if let Some(problems) = &status.problems {
        let tone = if problems.refused {
            Tone::Bad
        } else if problems.count > 0 {
            Tone::Warn
        } else {
            Tone::Plain
        };
        let mut line = vec![
            toned(problems.count.to_string(), tone),
            key(if problems.count == 1 {
                label::PROBLEM
            } else {
                label::PROBLEMS
            }),
        ];
        if problems.refused {
            line.extend([key("  "), toned(label::REFUSED, Tone::Bad)]);
        }
        lines.push(line);
        for note in &status.notes {
            let mut line = vec![key(label::INDENT)];
            let mut room = width.saturating_sub(chars(label::INDENT));
            if !note.place.is_empty() {
                line.push(key(format!("{} ", note.place)));
                room = room.saturating_sub(chars(&note.place) + 1);
            }
            line.push(plain(cut(&note.text, room)));
            lines.push(line);
        }
        let more = problems.count.saturating_sub(status.notes.len());
        if more > 0 {
            lines.push(vec![key(format!("{}+{more}{}", label::INDENT, label::MORE))]);
        }
    }
    lines
}

/// `text` cut to `room` characters, its last one `…` when it was longer.
#[must_use]
pub fn cut(text: &str, room: usize) -> String {
    if chars(text) <= room {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(room.saturating_sub(1)).collect();
    kept.push_str(label::ELLIPSIS);
    kept
}

/// A plugin as its line shows it: a loaded one's name alone and light; an off one's name and `off` (or `stopped`) grey;
/// a failed one's name and state red; a reloading one's (or one in a state the devkit does not know) name and state
/// light. Answers the runs and their width in characters.
fn plugin_cell(name: &str, state: PluginState, word: &str) -> (Vec<Run>, usize) {
    let runs = match state {
        PluginState::Loaded => return (vec![plain(name)], chars(name)),
        PluginState::Off => vec![key(name), key("  "), key(word)],
        PluginState::Failed => vec![toned(name, Tone::Bad), key("  "), toned(word, Tone::Bad)],
        PluginState::Reloading | PluginState::Other => vec![plain(name), key("  "), plain(word)],
    };
    (runs, chars(name) + 2 + chars(word))
}

/// The width of `text` in the overlay's monospace font, in characters.
fn chars(text: &str) -> usize {
    text.chars().count()
}

/// A plugin as the overlay lists it: its name, its state and the word it shows for it.
type PluginEntry<'a> = (&'a str, PluginState, &'a str);

/// `rows` as [`PluginEntry`]s.
fn plugin_entries(rows: &[PluginRow]) -> Vec<PluginEntry<'_>> {
    rows.iter()
        .map(|row| {
            let (state, word) = PluginState::of(row);
            (row.name.as_str(), state, word)
        })
        .collect()
}

/// `Plugins: 7 loaded  1 off  0 failed`: a reloading plugin counts as loaded, a failed count above 0 is red.
fn plugin_count_line(entries: &[PluginEntry<'_>]) -> Line {
    let count = |wanted: &[PluginState]| entries.iter().filter(|(_, state, _)| wanted.contains(state)).count();
    let loaded = count(&[PluginState::Loaded, PluginState::Reloading]);
    let off = count(&[PluginState::Off]);
    let failed = count(&[PluginState::Failed]);
    vec![
        key(label::PLUGINS),
        plain(loaded.to_string()),
        key(label::LOADED),
        key("  "),
        plain(off.to_string()),
        key(label::OFF),
        key("  "),
        toned(failed.to_string(), if failed > 0 { Tone::Bad } else { Tone::Plain }),
        key(label::FAILED),
    ]
}

/// `entries` ([`plugin_cell`]) in order, down one column, or down two side by side when there are more than
/// [`PLUGIN_ROWS`]. The first column is padded so the second lines up.
fn plugin_columns(entries: &[PluginEntry<'_>]) -> Vec<Line> {
    let height = if entries.len() > PLUGIN_ROWS {
        entries.len().div_ceil(2)
    } else {
        entries.len()
    };
    let (first, second) = entries.split_at(height);
    let cell = |&(name, state, word): &PluginEntry<'_>| plugin_cell(name, state, word);
    let width = first.iter().map(|entry| cell(entry).1).max().unwrap_or(0);
    let mut lines = Vec::new();
    for (index, entry) in first.iter().enumerate() {
        let (runs, used) = cell(entry);
        let mut line = vec![key(label::INDENT)];
        line.extend(runs);
        if let Some(other) = second.get(index) {
            line.push(key(" ".repeat(width - used + PLUGIN_GAP)));
            line.extend(cell(other).0);
        }
        lines.push(line);
    }
    lines
}

/// The session's plugins: the counts ([`plugin_count_line`]), then each plugin ([`plugin_cell`]) in load order, down
/// one column, or down two side by side when there are more than [`PLUGIN_ROWS`].
#[must_use]
pub fn plugin_lines(rows: &[PluginRow]) -> Vec<Line> {
    let entries = plugin_entries(rows);
    let mut lines = vec![plugin_count_line(&entries)];
    lines.extend(plugin_columns(&entries));
    lines
}

/// The session's plugins in short: the counts, then only the plugins that are off, failed or degraded, listed as
/// [`plugin_lines`] lists them. A plugin that is loaded, reloading or in a state the devkit does not know is in the
/// counts only.
#[must_use]
pub fn compact_plugin_lines(rows: &[PluginRow]) -> Vec<Line> {
    let entries = plugin_entries(rows);
    let mut lines = vec![plugin_count_line(&entries)];
    let unwell: Vec<PluginEntry<'_>> = entries
        .iter()
        .copied()
        .filter(|(_, state, _)| matches!(state, PluginState::Off | PluginState::Failed))
        .collect();
    lines.extend(plugin_columns(&unwell));
    lines
}

/// A byte count at the unit its size warrants, in at most seven characters: `512 B`, `12 KB`, `8.0 MB`, `412 MB`,
/// `2.00 GB`. A megabyte is 2^20 bytes.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn size_text(bytes: u64) -> String {
    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;
    let megabytes = bytes as f64 / MIB as f64;
    if bytes < KIB {
        format!("{bytes}{}", label::BYTES)
    } else if bytes < MIB {
        format!("{}{}", bytes / KIB, label::KB)
    } else if bytes < 10 * MIB {
        format!("{megabytes:.1}{}", label::MB)
    } else if bytes < GIB {
        format!("{megabytes:.0}{}", label::MB)
    } else {
        format!("{:.2}{}", bytes as f64 / GIB as f64, label::GB)
    }
}

/// The compositor's GPU memory on an output: `GPU memory: 412 MB of 2.00 GB` (the compositor's own and the clients',
/// against the budget; yellow past three quarters of it, red past nine tenths; `in use` when the budget is off), then
/// what its targets, scratch, capture, views and staging take, the clients' share, and the evictions and refusals
/// (yellow when a request was refused).
#[must_use]
pub fn gpu_memory_lines(memory: &GpuMemory) -> Vec<Line> {
    let used = memory.used();
    let tone = if memory.budget == 0 {
        Tone::Plain
    } else if used.saturating_mul(10) > memory.budget.saturating_mul(9) {
        Tone::Bad
    } else if used.saturating_mul(4) > memory.budget.saturating_mul(3) {
        Tone::Warn
    } else {
        Tone::Plain
    };
    let mut first = vec![key(label::GPU_MEMORY), toned(size_text(used), tone)];
    if memory.budget == 0 {
        first.push(key(label::IN_USE));
    } else {
        first.extend([key(label::OF_BUDGET), plain(size_text(memory.budget))]);
    }
    let pair = |name: &'static str, bytes: u64| [key(name), plain(size_text(bytes))];
    let join = |parts: Vec<[Run; 2]>| -> Line {
        let mut line = vec![key(label::INDENT)];
        for (index, part) in parts.into_iter().enumerate() {
            if index > 0 {
                line.push(key("  "));
            }
            line.extend(part);
        }
        line
    };
    let refused = if memory.refused > 0 { Tone::Warn } else { Tone::Plain };
    vec![
        first,
        join(vec![
            pair(label::TARGETS, memory.target),
            pair(label::SCRATCH, memory.scratch),
            pair(label::CAPTURE, memory.capture),
        ]),
        join(vec![
            pair(label::VIEWS, memory.views),
            pair(label::STAGING, memory.staging),
            pair(label::CLIENTS_MEMORY, memory.clients),
        ]),
        vec![
            key(label::INDENT),
            key(label::EVICTED),
            plain(size_text(memory.evicted)),
            key("  "),
            key(label::REFUSED_COUNT),
            toned(memory.refused.to_string(), refused),
        ],
    ]
}

/// The focused window: `Focus: org.example.Notes`, its title cut to `width` characters, and `640x480 @1.50  Wayland
/// 59.5 commits/s` with `unresponsive` in red, each only where the session says.
#[must_use]
pub fn focused_window_lines(window: &FocusedWindow, width: usize) -> Vec<Line> {
    let app = if window.app_id.is_empty() {
        label::NO_APP_ID
    } else {
        &window.app_id
    };
    let mut lines = vec![vec![key(label::FOCUS), plain(app)]];
    if !window.title.is_empty() {
        lines.push(vec![
            key(label::INDENT),
            plain(cut(&window.title, width.saturating_sub(chars(label::INDENT)))),
        ]);
    }
    let mut detail = vec![key(label::INDENT), plain(format!("{}x{}", window.width, window.height))];
    if let Some(scale) = window.scale {
        detail.extend([key(" @"), plain(format!("{scale:.2}"))]);
    }
    if let Some(xwayland) = window.xwayland {
        detail.extend([key("  "), plain(if xwayland { label::X11 } else { label::WAYLAND })]);
    }
    if let Some(rate) = window.commit_rate {
        detail.extend([key("  "), plain(format!("{rate:.1}")), key(label::COMMITS)]);
    }
    if window.unresponsive {
        detail.extend([key("  "), toned(label::UNRESPONSIVE, Tone::Bad)]);
    }
    lines.push(detail);
    lines
}

/// What the session counts of itself on one line, `Windows 5  Clients 4  Layers 2  Popups 1`, each only where it says.
#[must_use]
pub fn counts_line(counts: &SessionCounts) -> Option<Line> {
    let mut line = Vec::new();
    for (name, count) in [
        (label::WINDOWS, counts.windows),
        (label::CLIENTS, counts.clients),
        (label::LAYERS, counts.layer_surfaces),
        (label::POPUPS, counts.popups),
    ] {
        if let Some(count) = count {
            if !line.is_empty() {
                line.push(key("  "));
            }
            line.extend([key(name), plain(count.to_string())]);
        }
    }
    (!line.is_empty()).then_some(line)
}

/// The plugin thread: `Plugin thread: 12.5 ms longest (dock)` for the longest turn of the last second (yellow past
/// half the callback budget, red past it; `idle` when there was none), then the plugins that have budget strikes
/// (yellow, red at the strikes that degrade a plugin) or `no strikes`.
#[must_use]
pub fn plugin_thread_lines(host: &PluginHost) -> Vec<Line> {
    let mut first = vec![key(label::PLUGIN_THREAD)];
    if host.turn_max_ms > 0.0 {
        let tone = if host.turn_max_ms > TURN_BUDGET_MS {
            Tone::Bad
        } else if host.turn_max_ms > TURN_BUDGET_MS / 2.0 {
            Tone::Warn
        } else {
            Tone::Plain
        };
        first.extend([
            toned(millis(host.turn_max_ms), tone),
            key(label::MS),
            key(label::LONGEST),
        ]);
        if !host.turn_max_plugin.is_empty() {
            first.extend([key(" ("), plain(host.turn_max_plugin.clone()), key(")")]);
        }
    } else {
        first.push(key(label::IDLE));
    }
    let mut second = vec![key(label::INDENT)];
    for (name, strikes) in host.strikes.iter().filter(|(_, strikes)| *strikes > 0) {
        if second.len() > 1 {
            second.push(key("  "));
        }
        let tone = if *strikes >= STRIKES_DEGRADE {
            Tone::Bad
        } else {
            Tone::Warn
        };
        second.extend([plain(name.clone()), key(" "), toned(strikes.to_string(), tone)]);
    }
    if second.len() == 1 {
        second.push(key(label::NO_STRIKES));
    } else {
        second.insert(1, key(label::STRIKES));
    }
    vec![first, second]
}

/// The pointer and the keyboard: `Pointer: HEADLESS-1 412, 300` and what is under it (`over window  client
/// org.example.Notes`), then `Keyboard: us  shift ctrl`; each only where the session says.
#[must_use]
pub fn input_lines(seat: &Seat) -> Vec<Line> {
    let mut lines = Vec::new();
    if !seat.pointer_output.is_empty() {
        lines.push(vec![
            key(label::POINTER),
            plain(seat.pointer_output.clone()),
            key("  "),
            plain(format!("{:.0}, {:.0}", seat.pointer_x, seat.pointer_y)),
        ]);
        let mut under = vec![key(label::OVER)];
        if seat.pointer_surface.is_empty() || seat.pointer_surface == "none" {
            under.push(key(label::NOTHING));
        } else {
            under.push(plain(seat.pointer_surface.clone()));
            if !seat.pointer_owner.is_empty() {
                under.extend([
                    key("  "),
                    key(match seat.pointer_owner_kind.as_str() {
                        "none" | "" => String::new(),
                        kind => format!("{kind} "),
                    }),
                    plain(seat.pointer_owner.clone()),
                ]);
            }
        }
        lines.push(under);
    }
    if !seat.keyboard_layout.is_empty() || !seat.modifiers.is_empty() {
        let mut keyboard = vec![key(label::KEYBOARD)];
        if !seat.keyboard_layout.is_empty() {
            keyboard.push(plain(seat.keyboard_layout.clone()));
        }
        for modifier in &seat.modifiers {
            keyboard.extend([key("  "), plain(modifier.clone())]);
        }
        lines.push(keyboard);
    }
    lines
}

/// The host GPU on one line, `Host GPU: 37% busy  VRAM 1.00 GB / 16.0 GB  64 °C`, each part only where the driver
/// publishes it; `None` when it publishes none.
#[must_use]
pub fn host_gpu_line(gpu: &HostGpu) -> Option<Line> {
    if !gpu.is_known() {
        return None;
    }
    let mut line = vec![key(label::HOST_GPU)];
    let separate = |line: &mut Line| {
        if line.len() > 1 {
            line.push(key("  "));
        }
    };
    if let Some(busy) = gpu.busy_percent {
        separate(&mut line);
        line.extend([plain(busy.to_string()), key(label::BUSY)]);
    }
    match (gpu.vram_used, gpu.vram_total) {
        (Some(used), Some(total)) => {
            separate(&mut line);
            line.extend([
                key(label::VRAM),
                plain(size_text(used)),
                key(" / "),
                plain(size_text(total)),
            ]);
        }
        (Some(bytes), None) | (None, Some(bytes)) => {
            separate(&mut line);
            line.extend([key(label::VRAM), plain(size_text(bytes))]);
        }
        (None, None) => {}
    }
    if let Some(degrees) = gpu.temperature {
        separate(&mut line);
        line.extend([plain(format!("{degrees:.0}")), key(label::DEGREES)]);
    }
    Some(line)
}

/// The text of the leak watch: `Compositor: 312 MB  +4.2 MB in 10 min` (its resident memory now, and how far it moved
/// over the readings kept, `history` in KiB oldest first, [`LEAK_PERIOD`] apart) and `files 84  threads 31  retired
/// libs 2`, each only where it is known.
#[must_use]
pub fn leak_lines(history: &[u64], leak: &LeakFigures, retired: Option<u64>) -> Vec<Line> {
    let mut lines = Vec::new();
    if let (Some(&first), Some(&last)) = (history.first(), history.last()) {
        let mut line = vec![key(label::LEAK_MEMORY), plain(size_text(last.saturating_mul(1024)))];
        if history.len() > 1 {
            let (sign, moved) = if last >= first {
                ('+', last - first)
            } else {
                ('-', first - last)
            };
            let span = LEAK_PERIOD * u32::try_from(history.len() - 1).unwrap_or(u32::MAX);
            let (value, unit) = since(span);
            line.extend([
                key("  "),
                plain(format!("{sign}{}", size_text(moved.saturating_mul(1024)))),
                key(format!("{}{value}{unit}", label::LEAK_IN)),
            ]);
        }
        lines.push(line);
    }
    let mut counts = Vec::new();
    for (name, count) in [
        (label::FILES, leak.open_files),
        (label::THREADS, leak.threads),
        (label::RETIRED, retired),
    ] {
        if let Some(count) = count {
            if !counts.is_empty() {
                counts.push(key("  "));
            }
            counts.extend([key(name), plain(count.to_string())]);
        }
    }
    if !counts.is_empty() {
        lines.push(counts);
    }
    lines
}

/// The last warnings and errors of the log, each `WARN compositor/render message` cut to [`LOG_WIDTH`] characters,
/// the level yellow or red.
#[must_use]
pub fn log_lines(entries: &[LogEntry]) -> Vec<Line> {
    entries
        .iter()
        .map(|entry| {
            let (word, tone) = match entry.level {
                LogLevel::Warn => (label::WARN_LEVEL, Tone::Warn),
                LogLevel::Error => (label::ERROR_LEVEL, Tone::Bad),
            };
            let room = LOG_WIDTH.saturating_sub(chars(word) + 1);
            vec![toned(word, tone), key(" "), plain(cut(&entry.text, room))]
        })
        .collect()
}

/// The session's `Gnoblin devkit <version>` line, the frame rate, the timing and the missed frames.
fn session_lines(view: &HudView<'_>) -> Vec<Line> {
    let period = view.refresh.map(|refresh| 1000.0 / f64::from(refresh));
    let mut lines = vec![vec![key(label::DEVKIT), plain(env!("CARGO_PKG_VERSION"))]];

    let recent = view.history.and_then(|history| history.recent(view.now));
    let rate = view.history.map_or(0, |history| history.rate(view.now));
    let drawing = recent.is_some_and(|(_, age)| age < STALE);
    // A session that showed no new frame for a while is still, not at 0 frames a second.
    let idle = view.history.is_none_or(|history| {
        history
            .samples()
            .back()
            .is_none_or(|last| history.elapsed(view.now).saturating_sub(last.at) >= IDLE_AFTER)
    });
    let mut fps = if idle {
        vec![key(label::IDLE)]
    } else {
        vec![
            toned(rate.to_string(), frame_rate(rate, view.refresh, drawing)),
            key(label::FPS),
        ]
    };
    if let Some((summary, age)) = recent {
        let mean = summary.interval.mean;
        fps.push(key("  "));
        fps.push(toned(millis(mean), frame_time(mean, period)));
        fps.push(key(label::MS));
        if age >= STALE {
            fps.push(key(format!("  ({}{}", age.as_secs(), label::AGO)));
        }
    }
    lines.push(fps);

    let mut timing = Vec::new();
    if let Some(frames) = view.frames {
        timing.push(key(label::DRAW));
        timing.push(toned(millis(frames.draw_ms), budget(frames.draw_ms, period)));
        timing.push(key(label::MS));
    }
    if let Some((summary, _)) = recent {
        if !timing.is_empty() {
            timing.push(key("  "));
        }
        let show = summary.present.mean;
        timing.push(key(label::SHOW));
        timing.push(toned(millis(show), budget(show, period)));
        timing.push(key(label::MS));
    }
    if !timing.is_empty() {
        lines.push(timing);
    }
    if let Some(frames) = view.frames {
        let missed = match frames.missed {
            0 => Tone::Plain,
            // More than one in a hundred.
            missed if missed.saturating_mul(100) > frames.presented => Tone::Bad,
            _ => Tone::Warn,
        };
        lines.push(vec![
            key(label::MISSED),
            toned(frames.missed.to_string(), missed),
            key(label::OF),
            plain(frames.presented.to_string()),
        ]);
    }
    lines
}

/// The renderer, the GPU and the driver the session reports.
fn system_lines(view: &HudView<'_>) -> Vec<Line> {
    let mut lines = Vec::new();
    if let Some(renderer) = view.renderer {
        // Software drawing where a GPU renderer was asked for: the session fell back.
        let fell_back = view.gpu_asked && renderer.kind == "software";
        lines.push(vec![
            key(label::RENDERER),
            toned(renderer.name(), if fell_back { Tone::Warn } else { Tone::Plain }),
        ]);
        if !renderer.device.is_empty() {
            lines.push(vec![key(label::GPU), plain(renderer.device.clone())]);
        }
        if let Some(driver) = renderer.driver_line() {
            lines.push(vec![key(label::DRIVER), plain(driver)]);
        }
    }
    lines
}

/// The CPU shares and the resident memory of the compositor and the devkit.
fn cpu_memory_lines(cpu: &CpuShown) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut shares = Vec::new();
    for (share, name) in [(cpu.compositor, label::COMPOSITOR), (cpu.devkit, label::DEVKIT_PROCESS)] {
        if let Some(share) = share {
            shares.push(key(if shares.is_empty() { label::CPU } else { "  " }));
            // A share of one core, which may pass 100 %. The compositor runs in-process plugins on threads of their
            // own, so its share is not the load of its one frame loop: no range, neutral, like the devkit's.
            shares.push(plain(format!("{share:.0}")));
            shares.push(key(format!("%{name}")));
        }
    }
    if !shares.is_empty() {
        lines.push(shares);
    }
    let mut memory = Vec::new();
    for (kib, name) in [
        (cpu.compositor_kib, label::COMPOSITOR),
        (cpu.devkit_kib, label::DEVKIT_PROCESS),
    ] {
        if let Some(kib) = kib {
            memory.push(key(if memory.is_empty() { label::MEM } else { "  " }));
            memory.push(plain((kib / 1024).to_string()));
            memory.push(key(format!("{}{name}", label::MB)));
        }
    }
    if !memory.is_empty() {
        lines.push(memory);
    }
    lines
}

/// How wide the configuration's problem lines are: as wide as the output's lines, at least [`NOTE_WIDTH`].
fn note_width(view: &HudView<'_>) -> usize {
    view.output
        .iter()
        .map(|line| chars(line))
        .max()
        .unwrap_or(0)
        .max(NOTE_WIDTH)
}

/// The blocks of `panel` for `view`; none when it has nothing known to show.
fn blocks_of(panel: Panel, view: &HudView<'_>) -> Vec<Block> {
    let text = |lines: Vec<Line>| {
        if lines.is_empty() {
            Vec::new()
        } else {
            vec![Block::Lines(lines)]
        }
    };
    let one = |line: Option<Line>| text(line.into_iter().collect());
    let chart = |chart: Option<Chart>| chart.map(Block::Chart).into_iter().collect();
    let figures = view.figures;
    match panel {
        Panel::Session => text(session_lines(view)),
        Panel::Output => text(view.output.iter().map(|line| output_runs(line)).collect()),
        Panel::Config => text(config_lines(view.status, view.now, view.home, note_width(view))),
        Panel::Plugins => text(view.status.plugins.as_deref().map(plugin_lines).unwrap_or_default()),
        Panel::PluginsCompact => text(
            view.status
                .plugins
                .as_deref()
                .map(compact_plugin_lines)
                .unwrap_or_default(),
        ),
        Panel::System => text(system_lines(view)),
        Panel::CpuMemory => text(cpu_memory_lines(view.cpu)),
        Panel::FramePath => one(view.path.map(|path| vec![key(label::FRAMES), plain(path.label())])),
        Panel::Grab => one(view.grab.label().map(|text| {
            // A grab the desktop refused is yellow; none is shown while the grab is off.
            let tone = if view.grab == Grab::Asked {
                Tone::Warn
            } else {
                Tone::Plain
            };
            vec![toned(text, tone)]
        })),
        Panel::FocusedWindow => text(
            figures
                .focused
                .as_ref()
                .map(|window| focused_window_lines(window, note_width(view)))
                .unwrap_or_default(),
        ),
        Panel::SessionCounts => one(figures.counts.as_ref().and_then(counts_line)),
        Panel::PluginThread => text(
            figures
                .plugin_host
                .as_ref()
                .map(plugin_thread_lines)
                .unwrap_or_default(),
        ),
        Panel::Input => text(
            figures
                .seat
                .as_ref()
                .filter(|seat| seat.is_known())
                .map(input_lines)
                .unwrap_or_default(),
        ),
        Panel::GpuMemory => text(view.gpu_memory.as_ref().map(gpu_memory_lines).unwrap_or_default()),
        Panel::HostGpu => one(view.cpu.host_gpu.as_ref().and_then(host_gpu_line)),
        Panel::LeakWatch => {
            let retired = view.status.plugins.as_deref().and_then(figures::retired_libraries);
            let mut blocks = text(leak_lines(&view.cpu.memory_history, &view.cpu.leak, retired));
            blocks.extend(chart(memory_chart(&view.cpu.memory_history)));
            blocks
        }
        Panel::LogTail => text(log_lines(view.log)),
        Panel::FrameChart => chart(frame_chart(view)),
        Panel::DrawChart => chart(draw_chart(view)),
        Panel::CpuChart => chart(cpu_chart(view.cpu)),
    }
}

/// The overlay's panels for `view`: the ones the layout shows, with measured values only, bad ones toned, unknown ones
/// absent, in the order of [`Panel::ALL`].
#[must_use]
pub fn hud(view: &HudView<'_>) -> Hud {
    let panels = Panel::ALL
        .into_iter()
        .filter(|panel| view.layout.is_on(*panel))
        .filter_map(|panel| {
            let blocks = blocks_of(panel, view);
            (!blocks.is_empty()).then_some(PanelBody { panel, blocks })
        })
        .collect();
    Hud { panels }
}

/// One bar of a chart: its value and what its colour says; `None` for a gap of a still session (grey, full height).
type Bar = Option<(f32, Tone)>;

/// The frame chart's bars: the intervals of the last `count` frames the window showed, oldest first.
#[must_use]
pub fn frame_bars(history: &FrameHistory, count: usize, refresh: Option<u32>) -> Vec<Bar> {
    let period = refresh.map(|refresh| 1000.0 / f64::from(refresh));
    let intervals: Vec<f32> = history
        .samples()
        .iter()
        .filter_map(|sample| sample.interval_ms)
        .collect();
    intervals[intervals.len().saturating_sub(count)..]
        .iter()
        .map(|&ms| (ms < IDLE_MS).then(|| (ms, lateness(f64::from(ms), period))))
        .collect()
}

/// The least, the mean and the largest of the bars that are not gaps; `None` when all are.
#[must_use]
pub fn spread(bars: &[Bar]) -> Option<(f32, f32, f32)> {
    let values: Vec<f32> = bars.iter().flatten().map(|(value, _)| *value).collect();
    if values.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let least = values.iter().copied().fold(f32::INFINITY, f32::min);
    let most = values.iter().copied().fold(0.0, f32::max);
    Some((least, mean, most))
}

/// The frame chart's guide lines: the refresh's frame time and twice it, each labelled with its rate (`60 FPS`,
/// `30 FPS`); none when the refresh is not known.
#[must_use]
pub fn frame_guides(refresh: Option<u32>) -> Vec<(String, f32)> {
    refresh.map_or_else(Vec::new, |refresh| {
        let rate = f64::from(refresh);
        #[allow(clippy::cast_possible_truncation)]
        let period = (1000.0 / rate) as f32;
        vec![
            (format!("{rate}{}", label::FPS_GUIDE), period),
            (format!("{}{}", rate / 2.0, label::FPS_GUIDE), period * 2.0),
        ]
    })
}

/// The top of the frame chart: two refresh periods, so the refresh's guide sits at mid-height and the half rate's at
/// the top; without a refresh, the first of 40, 70 and 100 ms above the longest frame, else 250.
#[must_use]
pub fn frame_top(bars: &[Bar], refresh: Option<u32>) -> f32 {
    match refresh {
        #[allow(clippy::cast_possible_truncation)]
        Some(refresh) => (2000.0 / f64::from(refresh)) as f32,
        None => {
            let longest = bars.iter().flatten().map(|(ms, _)| *ms).fold(0.0, f32::max);
            [40.0, 70.0, 100.0]
                .into_iter()
                .find(|top| longest < *top)
                .unwrap_or(250.0)
        }
    }
}

/// From the picture's edges to the text and the charts, in points.
const INSET: f32 = 4.0;
/// The size of the text.
const SIZE: f32 = 12.0;
/// The size of a chart's labels.
const SMALL: f32 = 10.0;
/// A line's height; strips of adjacent lines touch.
const LINE: f32 = 14.0;
/// A strip's room left and right of its text.
const STRIP_PAD: f32 = 2.0;
/// A chart's width: a frame a point.
const CHART_WIDTH: f32 = 240.0;
/// A chart's bars' height.
const CHART_HEIGHT: f32 = 64.0;
/// A chart's band above its bars, holding min, avg and max.
const CHART_HEAD: f32 = 13.0;
/// A frame bar's pitch.
const FRAME_BAR: f32 = 1.0;
/// A CPU bar's pitch: a reading a pitch, so a minute fills the chart.
const CPU_BAR: f32 = 4.0;
/// A draw-time bar's pitch: [`DRAW_HISTORY`] readings fill the chart.
const DRAW_BAR: f32 = 2.0;
/// A memory bar's pitch: [`LEAK_HISTORY`] readings fill the chart.
const LEAK_BAR: f32 = 2.0;

fn font(size: f32) -> FontId {
    FontId::monospace(size)
}

/// `line` laid out on one row at `size`, each run in its tone's colour.
fn layout(painter: &egui::Painter, line: &[Run], size: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::default();
    for run in line {
        job.append(&run.text, 0.0, egui::TextFormat::simple(font(size), run.tone.colour()));
    }
    job.wrap.max_rows = 1;
    painter.layout_job(job)
}

/// `galley` at `pos` with its shadow under it.
fn shadowed(painter: &egui::Painter, pos: Pos2, galley: Arc<Galley>) {
    painter.galley_with_override_text_color(pos + Vec2::splat(1.0), galley.clone(), tint::SHADOW);
    painter.galley(pos, galley, tint::TEXT);
}

/// Paints `lines` one under the other from `top`, each on its own strip; `right` aligns them to `x` at their right
/// end, else at their left. Answers the rectangle they cover.
fn paint_column(painter: &egui::Painter, lines: &[Line], x: f32, top: f32, right: bool) -> Rect {
    let mut covered = Rect::NOTHING;
    for (index, line) in lines.iter().enumerate() {
        let galley = layout(painter, line, SIZE);
        let width = (galley.size().x + STRIP_PAD * 2.0).ceil();
        #[allow(clippy::cast_precision_loss)]
        let y = top + index as f32 * LINE;
        let strip = if right {
            Rect::from_min_size(Pos2::new(x - width, y), Vec2::new(width, LINE))
        } else {
            Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, LINE))
        };
        painter.rect_filled(strip, CornerRadius::ZERO, tint::STRIP);
        let text_at = Pos2::new(strip.min.x + STRIP_PAD, (y + (LINE - galley.size().y) / 2.0).round());
        shadowed(painter, text_at, galley);
        covered = covered.union(strip);
    }
    covered
}

/// A chart: its bars oldest first and their pitch, the values at its bottom and its top, its guide lines (label and
/// value), the unit after min, avg and max, and the precision they are written at.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    bars: Vec<Bar>,
    /// The bars the chart has room for: those not read yet show as empty slots left of the oldest.
    slots: usize,
    pitch: f32,
    /// The value at the bottom of the bars; 0 for a chart of a quantity that starts there.
    floor: f32,
    top: f32,
    guides: Vec<(String, f32)>,
    unit: &'static str,
    decimals: usize,
}

/// Paints `chart` in `rect` (its band and its bars) after F3's: a dark translucent background, one bar per value
/// newest at the right and an empty slot for each not read yet, guide lines labelled under their left end, and min,
/// avg and max across the band above.
fn paint_chart(painter: &egui::Painter, rect: Rect, chart: &Chart) {
    painter.rect_filled(rect, CornerRadius::ZERO, tint::CHART);
    let bars = Rect::from_min_max(Pos2::new(rect.min.x, rect.min.y + CHART_HEAD), rect.max);
    let y = |value: f32| {
        bars.max.y - ((value.clamp(chart.floor, chart.top) - chart.floor) / (chart.top - chart.floor)) * bars.height()
    };
    for index in 0..chart.slots.max(chart.bars.len()) {
        #[allow(clippy::cast_precision_loss)]
        let right = bars.max.x - index as f32 * chart.pitch;
        let left = right - chart.pitch.max(1.0) + if chart.pitch > 1.0 { 1.0 } else { 0.0 };
        if left < bars.min.x {
            break;
        }
        let (top, colour) = match chart.bars.iter().rev().nth(index) {
            Some(Some((value, tone))) => (y(*value).min(bars.max.y - 1.0), tone.bar()),
            Some(None) => (bars.min.y, tint::IDLE),
            None => (bars.min.y, tint::EMPTY),
        };
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bars.max.y)),
            CornerRadius::ZERO,
            colour,
        );
    }
    for (text, value) in &chart.guides {
        // A guide at the top is drawn there: the chart's top is worked out separately and may differ by a rounding.
        if *value > chart.top * 1.001 {
            continue;
        }
        let line_y = y(*value).round() + 0.5;
        painter.hline(bars.x_range(), line_y, Stroke::new(1.0, tint::GUIDE));
        let label = painter.layout_no_wrap(text.clone(), font(SMALL), tint::LABEL);
        shadowed(painter, Pos2::new(bars.min.x + 2.0, line_y + 1.0), label);
    }
    if let Some((least, mean, most)) = spread(&chart.bars) {
        let decimals = chart.decimals;
        let galleys = [(least, label::MIN), (mean, label::AVG), (most, label::MAX)].map(|(value, word)| {
            let line = [
                plain(format!("{value:.decimals$}")),
                key(format!("{}{word}", chart.unit)),
            ];
            layout(painter, &line, SMALL)
        });
        let places = header_places(galleys.each_ref().map(|galley| galley.size().x), rect.width() - 4.0);
        for (galley, place) in galleys.into_iter().zip(places) {
            if let Some(x) = place {
                shadowed(
                    painter,
                    Pos2::new((rect.min.x + 2.0 + x).round(), rect.min.y + 1.0),
                    galley,
                );
            }
        }
    }
}

/// The room kept between the labels of a chart's header, in points.
const HEADER_GAP: f32 = 8.0;

/// Where the `min`, `avg` and `max` labels of a chart's header start, from the band's left edge, for labels `widths`
/// wide in a band `room` wide: `min` at the left, `max` against the right and `avg` between them, centred. A label that
/// would come within [`HEADER_GAP`] of another is left out, whatever the widths: the `avg` first, then the `min`.
fn header_places(widths: [f32; 3], room: f32) -> [Option<f32>; 3] {
    let [least, mean, most] = widths;
    let most_at = (room - most).max(0.0);
    let least_fits = least + HEADER_GAP <= most_at;
    let mean_at = (room - mean) / 2.0;
    let mean_fits = least_fits && mean_at >= least + HEADER_GAP && mean_at + mean + HEADER_GAP <= most_at;
    [least_fits.then_some(0.0), mean_fits.then_some(mean_at), Some(most_at)]
}

/// The room between a chart and what stacks next to it, in points; text panels stack with their strips touching.
const CHART_GAP: f32 = 4.0;

/// How tall and wide a panel is, and whether it holds a chart, as [`arrange`] needs them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub panel: Panel,
    pub size: Vec2,
    pub chart: bool,
}

/// The room between panels that stack next to each other in a slot: none for two text panels, [`CHART_GAP`] when either
/// holds a chart.
fn gap_between(above: &Measured, below: &Measured) -> f32 {
    if above.chart || below.chart { CHART_GAP } else { 0.0 }
}

/// The rectangles of `stack` (the panels of `slot`, in stacking order) in `room`, each panel at its slot's side: a top
/// slot grows down from the top of `room`, a bottom slot up from its bottom, and a middle slot is centred on its
/// middle, though never higher than `floor` (the lowest a middle slot's top may be, below the top slot of its side).
/// Not checked against the edges of `room` or against other panels.
fn stack_rects(slot: Slot, room: Rect, floor: Option<f32>, stack: &[&Measured]) -> Vec<(Panel, Rect)> {
    let gaps: Vec<f32> = stack.windows(2).map(|pair| gap_between(pair[0], pair[1])).collect();
    let at = |top: f32, panel: &Measured| {
        let x = if slot.is_right() {
            room.max.x - panel.size.x
        } else {
            room.min.x
        };
        Rect::from_min_size(Pos2::new(x, top), panel.size)
    };
    let mut rects = Vec::with_capacity(stack.len());
    match slot.edge() {
        Edge::Top | Edge::Middle => {
            let total: f32 = stack.iter().map(|panel| panel.size.y).sum::<f32>() + gaps.iter().sum::<f32>();
            let mut top = if slot.edge() == Edge::Top {
                room.min.y
            } else {
                (room.center().y - total / 2.0).round().max(floor.unwrap_or(f32::MIN))
            };
            for (index, panel) in stack.iter().enumerate() {
                rects.push((panel.panel, at(top, panel)));
                top += panel.size.y + gaps.get(index).copied().unwrap_or(0.0);
            }
        }
        Edge::Bottom => {
            let mut bottom = room.max.y;
            for (index, panel) in stack.iter().enumerate() {
                rects.push((panel.panel, at(bottom - panel.size.y, panel)));
                bottom -= panel.size.y + gaps.get(index).copied().unwrap_or(0.0);
            }
        }
    }
    rects
}

/// Whether two rectangles cover some of the same area; touching edges do not.
fn overlap(a: Rect, b: Rect) -> bool {
    a.min.x < b.max.x && b.min.x < a.max.x && a.min.y < b.max.y && b.min.y < a.max.y
}

/// The slots in the order [`arrange`] places them: the top slots first, then the bottom ones, then the middle ones.
const PLACING: [Slot; 6] = [
    Slot::TopLeft,
    Slot::TopRight,
    Slot::BottomLeft,
    Slot::BottomRight,
    Slot::LeftMiddle,
    Slot::RightMiddle,
];

/// Where each of `measured` goes in `area` under `layout`: a slot stacks its panels as its edge says
/// ([`stack_rects`]), [`INSET`] in from the picture's edges. Each side is one column: its middle slot is centred as
/// far as the top slot above it allows, and starts below that slot's last panel when the top slot reaches past the
/// centred place.
///
/// Nothing overlaps and nothing leaves the picture, and what does not fit is dropped, never squeezed or cut:
///
/// - Slots are placed in the order of [`PLACING`], so on a small window the top slots keep their panels over the bottom
///   slots', and the middle slots, centred in what is left, give way to both.
/// - Within a slot the stack is tried whole, and when it does not fit the last panel of it is dropped and the stack
///   tried again, so the panel furthest from the slot's corner is the one that goes. A panel that does not fit on its own
///   (wider than the picture, taller than it, or on top of a panel already placed) is dropped.
///
/// Answers the placed panels' rectangles, in the order they were placed.
#[must_use]
pub fn arrange(area: Rect, layout: &Layout, measured: &[Measured]) -> Vec<(Panel, Rect)> {
    let room = area.shrink(INSET);
    let mut placed: Vec<(Panel, Rect)> = Vec::new();
    // For each top slot: the bottom of its last placed panel and that panel, which a middle slot stacks below.
    let mut top_ends: Vec<(Slot, f32, Measured)> = Vec::new();
    for slot in PLACING {
        let stack: Vec<&Measured> = layout
            .stack(slot)
            .into_iter()
            .filter_map(|panel| measured.iter().find(|candidate| candidate.panel == panel))
            .collect();
        let above = match slot {
            Slot::LeftMiddle => Slot::TopLeft,
            Slot::RightMiddle => Slot::TopRight,
            _ => slot,
        };
        let top_end = top_ends.iter().find(|(top, ..)| *top == above && above != slot);
        for keep in (1..=stack.len()).rev() {
            let floor = top_end.map(|(_, bottom, last)| bottom + gap_between(last, stack[0]));
            let rects = stack_rects(slot, room, floor, &stack[..keep]);
            let fits = rects.iter().all(|(_, rect)| {
                room.expand(0.01).contains_rect(*rect) && placed.iter().all(|(_, other)| !overlap(*rect, *other))
            });
            if fits {
                if slot.edge() == Edge::Top {
                    let bottom = rects.iter().map(|(_, rect)| rect.max.y).fold(room.min.y, f32::max);
                    top_ends.push((slot, bottom, *stack[keep - 1]));
                }
                placed.extend(rects);
                break;
            }
        }
    }
    placed
}

/// The width of a line's strip: its text and the room either side of it.
fn strip_width(painter: &egui::Painter, line: &[Run]) -> f32 {
    (layout(painter, line, SIZE).size().x + STRIP_PAD * 2.0).ceil()
}

/// How big `body` is when painted with `painter`'s fonts.
fn measure(painter: &egui::Painter, body: &PanelBody) -> Measured {
    measure_with(body, |line| strip_width(painter, line))
}

/// How big `body` is when each line's strip is `strip` points wide.
fn measure_with(body: &PanelBody, strip: impl Fn(&[Run]) -> f32) -> Measured {
    let mut size = Vec2::ZERO;
    for (index, block) in body.blocks.iter().enumerate() {
        let block_size = match block {
            Block::Lines(lines) => {
                #[allow(clippy::cast_precision_loss)]
                let height = lines.len() as f32 * LINE;
                Vec2::new(lines.iter().map(|line| strip(line)).fold(0.0, f32::max), height)
            }
            Block::Chart(_) => Vec2::new(CHART_WIDTH, CHART_HEAD + CHART_HEIGHT),
        };
        size.x = size.x.max(block_size.x);
        size.y += block_size.y + if index > 0 { CHART_GAP } else { 0.0 };
    }
    Measured {
        panel: body.panel,
        size,
        chart: body.blocks.iter().any(|block| matches!(block, Block::Chart(_))),
    }
}

/// Paints `body` in `rect`: its blocks from the top, left-aligned or, in a right slot (`right`), against the right
/// edge.
fn paint_body(painter: &egui::Painter, rect: Rect, body: &PanelBody, right: bool) {
    let mut top = rect.min.y;
    for block in &body.blocks {
        match block {
            Block::Lines(lines) => {
                let x = if right { rect.max.x } else { rect.min.x };
                let covered = paint_column(painter, lines, x, top, right);
                top = covered.max.y.max(top) + CHART_GAP;
            }
            Block::Chart(chart) => {
                let size = Vec2::new(CHART_WIDTH, CHART_HEAD + CHART_HEIGHT);
                let x = if right { rect.max.x - size.x } else { rect.min.x };
                paint_chart(painter, Rect::from_min_size(Pos2::new(x, top), size), chart);
                top += size.y + CHART_GAP;
            }
        }
    }
}

/// Where the overlay painted: each panel that fitted, with the rectangle it covers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawn {
    pub panels: Vec<(Panel, Rect)>,
}

#[cfg(test)]
impl Drawn {
    /// Where `panel` was painted; `None` when it was off, had nothing to show or did not fit.
    #[must_use]
    pub fn rect(&self, panel: Panel) -> Option<Rect> {
        self.panels
            .iter()
            .find(|(painted, _)| *painted == panel)
            .map(|(_, rect)| *rect)
    }
}

/// Paints the overlay of `view` over `area` (the output's picture), on a layer of its own above the window's panels
/// and below its menus. Paints only: it allocates nothing and senses nothing. Answers where it painted.
pub fn paint(ctx: &egui::Context, area: Rect, view: &HudView<'_>) -> Drawn {
    let painter = ctx
        .layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::unique("gnoblin-devkit-stats-overlay"),
        ))
        .with_clip_rect(area);
    let hud = hud(view);
    let measured: Vec<Measured> = hud.panels.iter().map(|body| measure(&painter, body)).collect();
    let panels = arrange(area, view.layout, &measured);
    for (panel, rect) in &panels {
        if let Some(body) = hud.body(*panel) {
            paint_body(&painter, *rect, body, view.layout.slot(*panel).is_right());
        }
    }
    Drawn { panels }
}

/// The frame-time chart of the window's frames: one bar per frame, newest at the right; `None` before the window showed
/// one.
fn frame_chart(view: &HudView<'_>) -> Option<Chart> {
    let history = view.history.filter(|history| !history.samples().is_empty())?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = (CHART_WIDTH / FRAME_BAR) as usize;
    let bars = frame_bars(history, count, view.refresh);
    // One frame has no interval before it, and a run of gaps of a still session has no frame time: a chart with no bar
    // to read says nothing, so it is not drawn.
    if bars.iter().all(Option::is_none) {
        return None;
    }
    Some(Chart {
        top: frame_top(&bars, view.refresh),
        bars,
        slots: 0,
        pitch: FRAME_BAR,
        floor: 0.0,
        guides: frame_guides(view.refresh),
        unit: label::MS,
        decimals: 1,
    })
}

/// The compositor's CPU over the last minute, one bar a reading; `None` before the first.
fn cpu_chart(cpu: &CpuShown) -> Option<Chart> {
    let history = &cpu.compositor_history;
    if history.is_empty() {
        return None;
    }
    let most = history.iter().copied().fold(0.0, f64::max);
    #[allow(clippy::cast_possible_truncation)]
    Some(Chart {
        bars: history.iter().map(|&share| Some((share as f32, Tone::Plain))).collect(),
        slots: CPU_HISTORY,
        pitch: CPU_BAR,
        // A core at the top, 50 % at mid-height; more when the compositor uses more than a core.
        top: ((most / 50.0).ceil() * 50.0).max(100.0) as f32,
        floor: 0.0,
        guides: [100_u16, 50]
            .map(|share| (format!("{share}{}", label::CPU_GUIDE), f32::from(share)))
            .to_vec(),
        unit: "%",
        decimals: 0,
    })
}

/// The compositor's draw time, a bar for each period it published, green under half the refresh period, yellow under
/// all of it and red over; `None` before it published any. With a known refresh the top is two periods and a line marks
/// one; without, the first of 10, 20, 40 and 80 ms above the longest draw.
fn draw_chart(view: &HudView<'_>) -> Option<Chart> {
    if view.draw_history.is_empty() {
        return None;
    }
    let period = view.refresh.map(|refresh| 1000.0 / f64::from(refresh));
    let longest = view.draw_history.iter().copied().fold(0.0, f32::max);
    #[allow(clippy::cast_possible_truncation)]
    let top = period.map_or_else(
        || {
            [10.0, 20.0, 40.0]
                .into_iter()
                .find(|top| longest < *top)
                .unwrap_or(80.0)
        },
        |period| (period * 2.0) as f32,
    );
    Some(Chart {
        bars: view
            .draw_history
            .iter()
            .map(|&ms| Some((ms, budget(f64::from(ms), period))))
            .collect(),
        slots: DRAW_HISTORY,
        pitch: DRAW_BAR,
        top,
        floor: 0.0,
        guides: frame_guides(view.refresh).into_iter().take(1).collect(),
        unit: label::MS,
        decimals: 1,
    })
}

/// The compositor's resident memory over the readings kept, in megabytes. The chart starts below the lowest reading, so
/// a slow climb shows as one; `None` before the first reading.
fn memory_chart(history: &[u64]) -> Option<Chart> {
    let (&least, &most) = (history.iter().min()?, history.iter().max()?);
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let megabytes = |kib: u64| (kib as f64 / 1024.0) as f32;
    let (least, most) = (megabytes(least), megabytes(most));
    // A step of a tenth of the spread, at least a megabyte, below and above what was read.
    let step = ((most - least) / 10.0).max(1.0);
    let floor = ((least - step) / step).floor().max(0.0) * step;
    let top = ((most + step) / step).ceil() * step;
    Some(Chart {
        bars: history.iter().map(|&kib| Some((megabytes(kib), Tone::Plain))).collect(),
        slots: LEAK_HISTORY,
        pitch: LEAK_BAR,
        top,
        floor,
        guides: Vec::new(),
        unit: label::MB,
        decimals: 0,
    })
}

/// The CPU and memory of the devkit and the compositor, read while the overlay is shown.
#[derive(Debug, Default)]
struct Cpu {
    at: Option<Instant>,
    devkit: CpuMeter,
    compositor: CpuMeter,
    /// The session's root process the compositor was looked for under.
    root: Option<u32>,
    compositor_pid: Option<u32>,
    looked: Option<Instant>,
    /// When the compositor's memory was last kept for the leak watch.
    leak_kept: Option<Instant>,
    /// The sysfs directory of the host GPU the host GPU panel reads, found when the compositor is looked for.
    gpu_device: Option<std::path::PathBuf>,
    shown: CpuShown,
}

impl Cpu {
    /// Reads the CPU times and memory once [`CPU_PERIOD`] has passed since the last reading. The compositor's memory is
    /// kept every [`LEAK_PERIOD`] whatever the layout shows, so the leak watch has its ten minutes when it is switched
    /// on; its open files and threads and the host GPU are read only while their panels are shown.
    fn sample(&mut self, now: Instant, root: Option<u32>, layout: &Layout) {
        if self.at.is_some_and(|at| now.saturating_duration_since(at) < CPU_PERIOD) {
            return;
        }
        self.at = Some(now);
        let proc = Path::new("/proc");
        if root != self.root {
            // Another session (a restart): its compositor is looked for and counted from scratch.
            self.root = root;
            self.compositor_pid = None;
            self.looked = None;
            self.compositor.reset();
            self.shown.compositor = None;
            self.shown.compositor_kib = None;
            self.shown.compositor_history.clear();
            self.shown.memory_history.clear();
            self.leak_kept = None;
        }
        if let Some(root) = root
            && self
                .looked
                .is_none_or(|at| now.saturating_duration_since(at) >= TREE_PERIOD)
        {
            self.looked = Some(now);
            let found = stats::compositor_among(proc, &launch::descendants(proc, root));
            if found != self.compositor_pid {
                self.compositor_pid = found;
                self.compositor.reset();
                self.shown.memory_history.clear();
                self.leak_kept = None;
            }
            self.gpu_device = figures::gpu_device(proc, Path::new("/sys"), self.compositor_pid);
        }
        let own = std::process::id();
        self.shown.devkit = stats::read_ticks(proc, own).and_then(|ticks| self.devkit.sample(now, ticks));
        self.shown.devkit_kib = stats::read_rss_kib(proc, own);
        let reading = self
            .compositor_pid
            .and_then(|pid| stats::read_ticks(proc, pid))
            .and_then(|ticks| self.compositor.sample(now, ticks));
        if let Some(share) = reading {
            let history = &mut self.shown.compositor_history;
            if history.len() == CPU_HISTORY {
                history.remove(0);
            }
            history.push(share);
        }
        self.shown.compositor = reading.or(self.shown.compositor.filter(|_| self.compositor_pid.is_some()));
        self.shown.compositor_kib = self.compositor_pid.and_then(|pid| stats::read_rss_kib(proc, pid));
        if let Some(kib) = self.shown.compositor_kib
            && self
                .leak_kept
                .is_none_or(|at| now.saturating_duration_since(at) >= LEAK_PERIOD)
        {
            self.leak_kept = Some(now);
            let history = &mut self.shown.memory_history;
            if history.len() == LEAK_HISTORY {
                history.remove(0);
            }
            history.push(kib);
        }
        self.shown.leak = match self.compositor_pid {
            Some(pid) if layout.is_on(Panel::LeakWatch) => figures::read_leak_figures(proc, pid),
            _ => LeakFigures::default(),
        };
        self.shown.host_gpu = self
            .gpu_device
            .as_deref()
            .filter(|_| layout.is_on(Panel::HostGpu))
            .and_then(figures::read_host_gpu);
    }
}

/// The stats overlay's CPU readings.
#[derive(Default)]
pub struct StatsPanel {
    cpu: Cpu,
}

impl StatsPanel {
    /// The last CPU and memory readings.
    #[must_use]
    pub fn cpu(&self) -> &CpuShown {
        &self.cpu.shown
    }

    /// Once a frame while the overlay is shown: reads the CPU and memory (`root` is a started session's root process)
    /// and what the panels of `layout` need from the host, and has the window drawn again after [`REFRESH`].
    pub fn tick(&mut self, ctx: &egui::Context, now: Instant, root: Option<u32>, layout: &Layout) {
        self.cpu.sample(now, root, layout);
        ctx.request_repaint_after(REFRESH);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use gnoblin_devkit::status::{Note, Problems};

    use super::*;

    static DEFAULT_LAYOUT: LazyLock<Layout> = LazyLock::new(Layout::default);

    /// A session that said nothing of the focused window, the counts, the plugin thread or the seat.
    static NO_FIGURES: SessionFigures = SessionFigures {
        focused: None,
        counts: None,
        plugin_host: None,
        seat: None,
    };

    const OUTPUT: [&str; 2] = [
        "NESTED-1  1280x800@60  scale 1.50  supersample 2.00",
        "          logical 853x533  render 2560x1600 @3.00",
    ];

    const FRAMES: CompositorFrames = CompositorFrames {
        draw_ms: 1.25,
        draw_max_ms: 3.5,
        interval_ms: 16.7,
        interval_max_ms: 33.4,
        missed: 2,
        presented: 1200,
    };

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

    /// A session whose configuration and plugins were not read.
    static UNREAD: SessionStatus = SessionStatus {
        config: None,
        revision: None,
        reloaded: None,
        problems: None,
        notes: Vec::new(),
        plugins: None,
    };

    fn view<'a>(history: Option<&'a FrameHistory>, cpu: &'a CpuShown, now: Instant) -> HudView<'a> {
        HudView {
            output: OUTPUT.map(str::to_owned),
            status: &UNREAD,
            home: None,
            refresh: Some(60),
            history,
            path: Some(FramePath::Gpu),
            cpu,
            now,
            frames: None,
            renderer: None,
            gpu_asked: false,
            grab: Grab::Off,
            layout: &DEFAULT_LAYOUT,
            gpu_memory: None,
            figures: &NO_FIGURES,
            draw_history: &[],
            log: &[],
        }
    }

    #[test]
    fn the_grab_has_a_line_while_it_is_on_that_says_whether_the_desktop_refused_it() {
        let none = CpuShown::default();
        let now = Instant::now();
        let (_, right) = hud(&view(None, &none, now)).plain();
        assert_eq!(right, ["Frames: GPU buffers (dmabuf)"], "no line while the grab is off");
        let kept = HudView {
            grab: Grab::Kept,
            ..view(None, &none, now)
        };
        let (_, right) = hud(&kept).plain();
        assert_eq!(right.last().map(String::as_str), Some("Input grabbed"));
        assert!(hud(&kept).toned(Tone::Warn).is_empty());
        let asked = HudView {
            grab: Grab::Asked,
            ..view(None, &none, now)
        };
        let (_, right) = hud(&asked).plain();
        assert_eq!(right.last().map(String::as_str), Some("Input grab refused"));
        assert_eq!(
            hud(&asked).toned(Tone::Warn),
            ["Input grab refused"],
            "a refused grab is yellow"
        );
    }

    fn renderer() -> RendererReport {
        RendererReport {
            kind: "gles".to_owned(),
            api_version: "3.2".to_owned(),
            device: "AMD Radeon RX 9060 XT (radeonsi, gfx1200)".to_owned(),
            driver: "radeonsi".to_owned(),
            driver_info: "Mesa 25.1.3".to_owned(),
        }
    }

    fn version() -> String {
        format!("{}{}", label::DEVKIT, env!("CARGO_PKG_VERSION"))
    }

    #[test]
    fn the_session_is_on_the_left_and_the_system_on_the_right() {
        let start = Instant::now();
        let busy = history(start, 16, 125);
        let now = start + Duration::from_millis(16 * 125);
        let cpu = CpuShown {
            devkit: Some(9.25),
            compositor: Some(18.4),
            devkit_kib: Some(85 * 1024 + 300),
            compositor_kib: Some(312 * 1024),
            compositor_history: vec![18.4],
            ..CpuShown::default()
        };
        let renderer = renderer();
        let reported = HudView {
            frames: Some(FRAMES),
            renderer: Some(&renderer),
            ..view(Some(&busy), &cpu, now)
        };
        let (left, right) = hud(&reported).plain();
        assert_eq!(
            left,
            [
                version(),
                "63 fps  16.0 ms".to_owned(),
                "draw 1.25 ms  show 0.80 ms".to_owned(),
                "missed 2 / 1200".to_owned(),
                OUTPUT[0].to_owned(),
                OUTPUT[1].to_owned(),
            ]
        );
        assert_eq!(
            right,
            [
                "Renderer: OpenGL ES",
                "GPU: AMD Radeon RX 9060 XT (radeonsi, gfx1200)",
                "Driver: radeonsi Mesa 25.1.3",
                "CPU: 18% compositor  9% devkit",
                "Mem: 312 MB compositor  85 MB devkit",
                "Frames: GPU buffers (dmabuf)",
            ]
        );
        assert_eq!(
            hud(&reported).toned(Tone::Warn),
            ["2"],
            "only the missed refreshes are not as they should be"
        );
        let hud = hud(&reported);
        let keys: Vec<&str> = hud
            .toned(Tone::Key)
            .into_iter()
            .filter(|key| !key.trim().is_empty())
            .collect();
        assert_eq!(
            keys,
            [
                "Gnoblin devkit ",
                " fps",
                " ms",
                "draw ",
                " ms",
                "show ",
                " ms",
                "missed ",
                " / ",
                "scale",
                "supersample",
                "logical",
                "render",
                "Renderer: ",
                "GPU: ",
                "Driver: ",
                "CPU: ",
                "% compositor",
                "% devkit",
                "Mem: ",
                " MB compositor",
                " MB devkit",
                "Frames: ",
            ],
            "labels, units and qualifiers are grey; the values light"
        );
    }

    #[test]
    fn values_out_of_their_range_are_yellow_or_red() {
        let start = Instant::now();
        let cpu = CpuShown {
            compositor: Some(103.0),
            devkit: Some(97.0),
            ..CpuShown::default()
        };
        // 30 frames a second on a 60 Hz output: the rate below 59, the mean over one period; CPU has no range.
        let slow = history(start, 33, 70);
        let now = start + Duration::from_millis(33 * 70);
        let hud_slow = hud(&view(Some(&slow), &cpu, now));
        assert_eq!(hud_slow.toned(Tone::Warn), ["31", "33.0"]);
        // 20 frames a second: below half the refresh, over two periods; a draw over a whole period; 13 missed of 1200.
        let slower = history(start, 50, 60);
        let late = HudView {
            frames: Some(CompositorFrames {
                draw_ms: 17.0,
                missed: 13,
                ..FRAMES
            }),
            ..view(Some(&slower), &cpu, start + Duration::from_millis(50 * 60))
        };
        assert_eq!(hud(&late).toned(Tone::Bad), ["20", "50.0", "17.0", "13"]);
        // A draw over half a period is yellow.
        let half = HudView {
            frames: Some(CompositorFrames { draw_ms: 9.0, ..FRAMES }),
            ..view(None, &cpu, start)
        };
        assert_eq!(hud(&half).toned(Tone::Warn), ["9.00", "2"]);
        // A still desktop's low rate is not a problem.
        let still = history(start, 400, 10);
        assert!(
            hud(&view(Some(&still), &cpu, start + Duration::from_secs(4)))
                .toned(Tone::Warn)
                .is_empty()
        );
        assert_eq!(
            frame_rate(59, Some(60), true),
            Tone::Plain,
            "the refresh less one is in range"
        );
        assert_eq!(
            frame_time(16.8, Some(1000.0 / 60.0)),
            Tone::Plain,
            "a mean at the period, give or take rounding"
        );
        assert_eq!(frame_time(17.0, Some(1000.0 / 60.0)), Tone::Warn);

        // Software where a GPU renderer was asked for is yellow; asked for or as config.kdl says, neutral.
        let software = RendererReport {
            kind: "software".to_owned(),
            ..RendererReport::default()
        };
        let fell_back = HudView {
            renderer: Some(&software),
            gpu_asked: true,
            ..view(None, &cpu, start)
        };
        assert_eq!(hud(&fell_back).toned(Tone::Warn), ["software"]);
        let chosen = HudView {
            renderer: Some(&software),
            ..view(None, &cpu, start)
        };
        assert!(hud(&chosen).toned(Tone::Warn).is_empty());
        assert_eq!(
            Tone::Good.colour(),
            tint::TEXT,
            "a value in range has the text's colour"
        );
        assert_eq!(Tone::Good.bar(), tint::GOOD, "and is green in a chart");
    }

    #[test]
    fn what_is_not_known_is_not_shown_and_old_figures_say_how_old() {
        let start = Instant::now();
        let none = CpuShown::default();
        let empty = HudView {
            path: None,
            ..view(None, &none, start)
        };
        let (left, right) = hud(&empty).plain();
        assert_eq!(
            left,
            [version(), "idle".to_owned(), OUTPUT[0].to_owned(), OUTPUT[1].to_owned()]
        );
        assert!(right.is_empty(), "{right:?}");

        // Busy, then still for 12 s: the busy figure with its age.
        let busy = history(start, 16, 125);
        let later = start + Duration::from_millis(16 * 125) + Duration::from_secs(12);
        let (left, _) = hud(&view(Some(&busy), &none, later)).plain();
        assert_eq!(left[1], "idle  16.0 ms  (12 s ago)");
        assert_eq!(left[2], "show 0.80 ms");
    }

    #[test]
    fn the_frame_chart_has_a_bar_a_frame_and_guides_from_the_real_refresh() {
        let start = Instant::now();
        let mut frames = history(start, 16, 50);
        // A 40 ms frame, then a still gap of half a second, then one more frame.
        frames.record(start + Duration::from_millis(16 * 50 + 40), Duration::ZERO, 51);
        frames.record(start + Duration::from_millis(16 * 50 + 540), Duration::ZERO, 52);
        frames.record(start + Duration::from_millis(16 * 50 + 556), Duration::ZERO, 53);
        let bars = frame_bars(&frames, 4, Some(60));
        assert_eq!(
            bars,
            [
                Some((16.0, Tone::Good)),
                Some((40.0, Tone::Bad)),
                None,
                Some((16.0, Tone::Good))
            ],
            "the last four, a still gap grey"
        );
        assert_eq!(
            frame_bars(&frames, 1000, Some(60)).len(),
            52,
            "one bar a frame after the first"
        );
        assert_eq!(
            spread(&bars),
            Some((16.0, 24.0, 40.0)),
            "min, avg and max leave the gap out"
        );
        assert_eq!(spread(&[None]), None);
        let guides = frame_guides(Some(60));
        assert_eq!(
            guides.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>(),
            ["60 FPS", "30 FPS"]
        );
        assert!(
            (guides[0].1 - 16.667).abs() < 1e-3 && (guides[1].1 - 33.333).abs() < 1e-3,
            "{guides:?}"
        );
        assert_eq!(frame_guides(Some(75))[1].0, "37.5 FPS");
        assert!(frame_guides(None).is_empty());
        assert!(
            (frame_top(&bars, Some(60)) - 2000.0 / 60.0).abs() < 1e-3,
            "two refresh periods: 60 FPS at mid-height"
        );
        assert_eq!(frame_top(&bars, None), 70.0, "room above the longest frame");
    }

    /// A session that says something of everything the panels show.
    struct Rich {
        status: SessionStatus,
        figures: SessionFigures,
        cpu: CpuShown,
        draw: Vec<f32>,
        log: Vec<LogEntry>,
        renderer: RendererReport,
    }

    impl Rich {
        fn new() -> Self {
            Self {
                status: SessionStatus {
                    config: Some("/home/k/.config/gnoblin/devkit.kdl".into()),
                    revision: Some(4),
                    reloaded: None,
                    problems: Some(Problems {
                        count: 0,
                        refused: false,
                    }),
                    notes: Vec::new(),
                    plugins: Some(vec![
                        row("window-menu", "running"),
                        row("tiler", "disabled"),
                        row("clock", "failed"),
                    ]),
                },
                figures: SessionFigures {
                    focused: Some(FocusedWindow {
                        app_id: "org.example.Notes".to_owned(),
                        title: "Quarterly notes".to_owned(),
                        width: 640,
                        height: 480,
                        scale: Some(1.5),
                        xwayland: Some(false),
                        commit_rate: Some(59.5),
                        unresponsive: false,
                    }),
                    counts: Some(SessionCounts {
                        windows: Some(5),
                        clients: Some(4),
                        layer_surfaces: Some(2),
                        popups: Some(1),
                    }),
                    plugin_host: Some(PluginHost {
                        turn_max_ms: 12.5,
                        turn_max_plugin: "dock".to_owned(),
                        strikes: vec![("dock".to_owned(), 1)],
                    }),
                    seat: Some(Seat {
                        pointer_output: "HEADLESS-1".to_owned(),
                        pointer_x: 412.0,
                        pointer_y: 300.0,
                        pointer_surface: "window".to_owned(),
                        pointer_owner_kind: "client".to_owned(),
                        pointer_owner: "org.example.Notes".to_owned(),
                        keyboard_layout: "us".to_owned(),
                        modifiers: vec!["shift".to_owned()],
                    }),
                },
                cpu: CpuShown {
                    devkit: Some(3.0),
                    compositor: Some(40.0),
                    devkit_kib: Some(85 * 1024),
                    compositor_kib: Some(312 * 1024),
                    compositor_history: vec![30.0, 40.0],
                    memory_history: (0..30).map(|step| (300 + step) * 1024).collect(),
                    leak: LeakFigures {
                        open_files: Some(84),
                        threads: Some(31),
                    },
                    host_gpu: Some(HostGpu {
                        busy_percent: Some(37),
                        vram_used: Some(1 << 30),
                        vram_total: Some(16 << 30),
                        temperature: Some(64.2),
                    }),
                },
                draw: vec![1.0, 2.5, 4.0, 9.0],
                log: vec![
                    LogEntry {
                        level: LogLevel::Warn,
                        text: "compositor/render a buffer was refused".to_owned(),
                    },
                    LogEntry {
                        level: LogLevel::Error,
                        text: "plugins/dock the plugin failed to load".to_owned(),
                    },
                ],
                renderer: renderer(),
            }
        }
    }

    const MEMORY: GpuMemory = GpuMemory {
        target: 24 << 20,
        scratch: 12 << 20,
        staging: 1 << 20,
        views: 140 << 20,
        capture: 8 << 20,
        total: 185 << 20,
        clients: 227 << 20,
        budget: 2 << 30,
        refused: 0,
        evicted: 12 << 20,
    };

    /// One frame of a window of `size` whose whole area is the stream (a click-and-drag response, as the window's) with
    /// the overlay of `layout` painted over it, with `events`; answers whether the stream was clicked and hovered, and
    /// the overlay. The session says something of everything.
    fn frame_of(ctx: &egui::Context, size: Vec2, layout: &Layout, events: Vec<egui::Event>) -> (bool, bool, Drawn) {
        let start = Instant::now();
        let busy = history(start, 16, 60);
        let rich = Rich::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..egui::RawInput::default()
        };
        let mut shown = None;
        let mut output = ctx.run_ui(input, |ui| {
            let area = ui.max_rect();
            let stream = ui.allocate_rect(area, egui::Sense::click_and_drag());
            let view = HudView {
                frames: Some(FRAMES),
                renderer: Some(&rich.renderer),
                layout,
                status: &rich.status,
                figures: &rich.figures,
                gpu_memory: Some(MEMORY),
                draw_history: &rich.draw,
                log: &rich.log,
                home: Some(Path::new("/home/k")),
                ..view(Some(&busy), &rich.cpu, start + Duration::from_millis(16 * 60))
            };
            let drawn = paint(ui.ctx(), area, &view);
            shown = Some((stream.clicked(), stream.hovered(), drawn));
        });
        output.textures_delta.clear();
        shown.expect("painted")
    }

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>) -> (bool, bool, Drawn) {
        frame_of(ctx, Vec2::new(800.0, 600.0), &DEFAULT_LAYOUT, events)
    }

    #[test]
    fn the_overlay_takes_no_input_and_keeps_to_the_corners() {
        let ctx = egui::Context::default();
        crate::style::apply(&ctx);
        let (_, _, drawn) = frame(&ctx, Vec::new());
        let session = drawn.rect(Panel::Session).expect("the session");
        assert_eq!(session.min, Pos2::new(INSET, INSET), "the session at the top left");
        assert_eq!(session.height(), LINE * 4.0, "four lines whose strips touch");
        let output = drawn.rect(Panel::Output).expect("the output");
        assert_eq!(
            (output.min.x, output.min.y, output.height()),
            (INSET, session.max.y, LINE * 2.0),
            "the output's lines right under the session's"
        );
        let system = drawn.rect(Panel::System).expect("the system");
        assert_eq!(
            (system.max.x, system.min.y),
            (800.0 - INSET, INSET),
            "the system at the top right"
        );
        let frames = drawn.rect(Panel::FrameChart).expect("a frame chart");
        assert_eq!(
            (frames.min.x, frames.max.y),
            (INSET, 600.0 - INSET),
            "the frame chart at the bottom left"
        );
        assert_eq!(frames.size(), Vec2::new(CHART_WIDTH, CHART_HEAD + CHART_HEIGHT));
        let cpu = drawn.rect(Panel::CpuChart).expect("a CPU chart");
        assert_eq!(
            cpu.max,
            Pos2::new(800.0 - INSET, 600.0 - INSET),
            "the CPU chart at the bottom right"
        );

        let at = session.center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        frame(&ctx, vec![egui::Event::PointerMoved(at), button(true)]);
        let (clicked, hovered, _) = frame(&ctx, vec![button(false)]);
        assert!(hovered, "the stream under the overlay is hovered");
        assert!(clicked, "a click on the overlay is the stream's");
    }

    fn measured(panel: Panel, width: f32, height: f32) -> Measured {
        Measured {
            panel,
            size: Vec2::new(width, height),
            chart: false,
        }
    }

    fn rect_of(placed: &[(Panel, Rect)], panel: Panel) -> Option<Rect> {
        placed
            .iter()
            .find(|(placed, _)| *placed == panel)
            .map(|(_, rect)| *rect)
    }

    #[test]
    fn a_slot_stacks_its_panels_down_from_the_top_up_from_the_bottom_and_centred_in_the_middle() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let mut layout = Layout::default();
        for panel in Panel::ALL {
            layout.set_on(panel, false);
        }
        for (panel, slot) in [
            (Panel::Session, Slot::TopLeft),
            (Panel::Output, Slot::TopLeft),
            (Panel::System, Slot::TopRight),
            (Panel::CpuMemory, Slot::TopRight),
            (Panel::FrameChart, Slot::BottomLeft),
            (Panel::DrawChart, Slot::BottomLeft),
            (Panel::CpuChart, Slot::BottomRight),
            (Panel::FocusedWindow, Slot::LeftMiddle),
            (Panel::SessionCounts, Slot::LeftMiddle),
            (Panel::GpuMemory, Slot::RightMiddle),
        ] {
            layout.set_on(panel, true);
            layout.set_slot(panel, slot);
        }
        let sizes = [
            measured(Panel::Session, 100.0, 28.0),
            measured(Panel::Output, 120.0, 14.0),
            measured(Panel::System, 90.0, 28.0),
            measured(Panel::CpuMemory, 70.0, 14.0),
            Measured {
                chart: true,
                ..measured(Panel::FrameChart, 60.0, 40.0)
            },
            Measured {
                chart: true,
                ..measured(Panel::DrawChart, 60.0, 30.0)
            },
            Measured {
                chart: true,
                ..measured(Panel::CpuChart, 60.0, 40.0)
            },
            measured(Panel::FocusedWindow, 80.0, 28.0),
            measured(Panel::SessionCounts, 50.0, 14.0),
            measured(Panel::GpuMemory, 100.0, 56.0),
        ];
        let placed = arrange(area, &layout, &sizes);
        assert_eq!(placed.len(), 10, "all fit");
        let at = |panel| rect_of(&placed, panel).expect("placed");
        // Top slots: down from the top, first panel nearest the corner, strips touching.
        assert_eq!(at(Panel::Session).min, Pos2::new(INSET, INSET));
        assert_eq!(at(Panel::Output).min, Pos2::new(INSET, INSET + 28.0));
        assert_eq!(
            at(Panel::System).max.x,
            400.0 - INSET,
            "a right slot is against the right edge"
        );
        assert_eq!(at(Panel::CpuMemory).min.y, INSET + 28.0);
        // Bottom slots: up from the bottom, the first panel nearest the corner, a chart four points off its neighbour.
        assert_eq!(at(Panel::FrameChart).max.y, 300.0 - INSET);
        assert_eq!(at(Panel::DrawChart).max.y, 300.0 - INSET - 40.0 - CHART_GAP);
        assert_eq!(at(Panel::CpuChart).max, Pos2::new(400.0 - INSET, 300.0 - INSET));
        // Middle slots: the stack's middle is the picture's middle.
        let left = at(Panel::FocusedWindow).union(at(Panel::SessionCounts));
        assert_eq!(left.height(), 42.0);
        assert_eq!(left.center().y, 150.0, "centred vertically");
        assert_eq!(at(Panel::SessionCounts).min.y, at(Panel::FocusedWindow).max.y);
        assert_eq!(at(Panel::GpuMemory).center().y, 150.0);
        assert_eq!(at(Panel::GpuMemory).max.x, 400.0 - INSET);
        // And nothing overlaps.
        for (index, (_, rect)) in placed.iter().enumerate() {
            for (_, other) in &placed[index + 1..] {
                assert!(!overlap(*rect, *other), "{rect:?} and {other:?}");
            }
        }
    }

    #[test]
    fn panels_that_do_not_fit_are_dropped_the_last_of_a_stack_first_and_nothing_overlaps() {
        let mut layout = Layout::default();
        for panel in Panel::ALL {
            layout.set_on(panel, false);
        }
        for (panel, slot) in [
            (Panel::Session, Slot::TopLeft),
            (Panel::Output, Slot::TopLeft),
            (Panel::Plugins, Slot::TopLeft),
            (Panel::System, Slot::TopRight),
            (Panel::FrameChart, Slot::BottomLeft),
            (Panel::FocusedWindow, Slot::LeftMiddle),
        ] {
            layout.set_on(panel, true);
            layout.set_slot(panel, slot);
        }
        let sizes = [
            measured(Panel::Session, 100.0, 56.0),
            measured(Panel::Output, 150.0, 28.0),
            measured(Panel::Plugins, 90.0, 100.0),
            measured(Panel::System, 120.0, 28.0),
            Measured {
                chart: true,
                ..measured(Panel::FrameChart, 240.0, 77.0)
            },
            measured(Panel::FocusedWindow, 100.0, 42.0),
        ];
        let placed_in = |width: f32, height: f32| {
            let placed = arrange(
                Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height)),
                &layout,
                &sizes,
            );
            for (index, (_, rect)) in placed.iter().enumerate() {
                assert!(
                    Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height)).contains_rect(*rect),
                    "{rect:?} is inside the picture"
                );
                for (_, other) in &placed[index + 1..] {
                    assert!(!overlap(*rect, *other), "{rect:?} and {other:?}");
                }
            }
            placed.into_iter().map(|(panel, _)| panel).collect::<Vec<_>>()
        };
        assert_eq!(
            placed_in(600.0, 500.0),
            [
                Panel::Session,
                Panel::Output,
                Panel::Plugins,
                Panel::System,
                Panel::FrameChart,
                Panel::FocusedWindow
            ],
            "a roomy window has them all"
        );
        // 250 high: the top left's three panels (184) fit; the chart under them (77) would sit on the plugins and goes,
        // while the middle panel (42) moves down below the plugins and still fits.
        assert_eq!(
            placed_in(600.0, 250.0),
            [
                Panel::Session,
                Panel::Output,
                Panel::Plugins,
                Panel::System,
                Panel::FocusedWindow
            ]
        );
        // 150 high: the three (184) do not fit, so the last of the stack, the plugins, is dropped; the middle panel
        // moves down below the output (84) and still fits.
        assert_eq!(
            placed_in(600.0, 150.0),
            [Panel::Session, Panel::Output, Panel::System, Panel::FocusedWindow]
        );
        // 80 high: the session and the output (84) do not fit either: the output goes too.
        assert_eq!(placed_in(600.0, 80.0), [Panel::Session, Panel::System]);
        // 200 wide: the system's 120 would sit on the session's 100; the chart is 240 wide in a picture of 192.
        assert_eq!(
            placed_in(200.0, 500.0),
            [Panel::Session, Panel::Output, Panel::Plugins, Panel::FocusedWindow],
            "a panel wider than the picture, or on another panel, is dropped"
        );
        assert!(placed_in(40.0, 40.0).is_empty(), "a tiny picture shows nothing");
    }

    fn side_layout(panels: &[(Panel, Slot)]) -> Layout {
        let mut layout = Layout::default();
        for panel in Panel::ALL {
            layout.set_on(panel, false);
        }
        for &(panel, slot) in panels {
            layout.set_on(panel, true);
            layout.set_slot(panel, slot);
        }
        layout
    }

    fn assert_clear(area: Rect, placed: &[(Panel, Rect)]) {
        for (index, (_, rect)) in placed.iter().enumerate() {
            assert!(area.contains_rect(*rect), "{rect:?} is inside the picture");
            for (_, other) in &placed[index + 1..] {
                assert!(!overlap(*rect, *other), "{rect:?} and {other:?}");
            }
        }
    }

    #[test]
    fn a_tall_top_slot_pushes_the_middle_slot_below_it() {
        let layout = side_layout(&[
            (Panel::Plugins, Slot::TopLeft),
            (Panel::FocusedWindow, Slot::LeftMiddle),
            (Panel::FrameChart, Slot::BottomLeft),
        ]);
        let sizes = [
            measured(Panel::Plugins, 90.0, 160.0),
            measured(Panel::FocusedWindow, 80.0, 28.0),
            Measured {
                chart: true,
                ..measured(Panel::FrameChart, 60.0, 40.0)
            },
        ];
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let placed = arrange(area, &layout, &sizes);
        assert_eq!(placed.len(), 3);
        assert_clear(area, &placed);
        let top = rect_of(&placed, Panel::Plugins).expect("placed");
        let middle = rect_of(&placed, Panel::FocusedWindow).expect("placed");
        assert_eq!(top.max.y, INSET + 160.0);
        assert_eq!(middle.min.y, top.max.y, "text panels touch");
        assert!(middle.min.y > 150.0 - 14.0, "moved down from the centre");
    }

    #[test]
    fn a_middle_slot_that_no_longer_fits_drops_its_last_panels_not_overlaps() {
        let layout = side_layout(&[
            (Panel::Plugins, Slot::TopLeft),
            (Panel::FocusedWindow, Slot::LeftMiddle),
            (Panel::SessionCounts, Slot::LeftMiddle),
            (Panel::FrameChart, Slot::BottomLeft),
        ]);
        let sizes = [
            measured(Panel::Plugins, 90.0, 120.0),
            measured(Panel::FocusedWindow, 80.0, 28.0),
            measured(Panel::SessionCounts, 80.0, 28.0),
            Measured {
                chart: true,
                ..measured(Panel::FrameChart, 60.0, 40.0)
            },
        ];
        // The top ends at 128 and the chart starts at 220 - 8 - 40 = 172, so one middle panel (28) fits.
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 220.0));
        let placed = arrange(area, &layout, &sizes);
        assert_clear(area, &placed);
        let kept: Vec<Panel> = placed.iter().map(|(panel, _)| *panel).collect();
        assert_eq!(
            kept,
            [Panel::Plugins, Panel::FrameChart, Panel::FocusedWindow],
            "the second middle panel went"
        );
        assert!(rect_of(&placed, Panel::FocusedWindow).expect("placed").min.y >= INSET + 120.0);
    }

    #[test]
    fn the_bottom_slot_never_overlaps_what_is_above_on_any_window_size() {
        let layout = side_layout(&[
            (Panel::Plugins, Slot::TopLeft),
            (Panel::FocusedWindow, Slot::LeftMiddle),
            (Panel::SessionCounts, Slot::LeftMiddle),
            (Panel::FrameChart, Slot::BottomLeft),
            (Panel::DrawChart, Slot::BottomLeft),
            (Panel::GpuMemory, Slot::RightMiddle),
            (Panel::System, Slot::TopRight),
        ]);
        let sizes = [
            measured(Panel::Plugins, 90.0, 120.0),
            measured(Panel::FocusedWindow, 80.0, 28.0),
            measured(Panel::SessionCounts, 80.0, 28.0),
            Measured {
                chart: true,
                ..measured(Panel::FrameChart, 60.0, 40.0)
            },
            Measured {
                chart: true,
                ..measured(Panel::DrawChart, 60.0, 30.0)
            },
            measured(Panel::GpuMemory, 100.0, 56.0),
            measured(Panel::System, 90.0, 28.0),
        ];
        for height in (20..500).step_by(7) {
            for width in [60.0, 200.0, 400.0, 800.0] {
                #[allow(clippy::cast_precision_loss)]
                let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height as f32));
                assert_clear(area, &arrange(area, &layout, &sizes));
            }
        }
    }

    fn row(name: &str, state: &str) -> PluginRow {
        PluginRow {
            name: name.to_owned(),
            state: state.to_owned(),
            ..PluginRow::default()
        }
    }

    #[test]
    fn the_configuration_and_the_plugins_follow_the_output_lines() {
        let start = Instant::now();
        let now = start + Duration::from_secs(12);
        let none = CpuShown::default();
        let status = SessionStatus {
            config: Some("/home/k/.config/gnoblin/devkit.kdl".into()),
            revision: Some(4),
            reloaded: Some(start),
            problems: Some(Problems {
                count: 0,
                refused: false,
            }),
            notes: Vec::new(),
            plugins: Some(vec![row("window-menu", "running"), row("tiler", "disabled")]),
        };
        let shown = HudView {
            status: &status,
            home: Some(Path::new("/home/k")),
            ..view(None, &none, now)
        };
        let hud = hud(&shown);
        let (left, _) = hud.plain();
        assert_eq!(
            left[2..],
            [
                OUTPUT[0],
                OUTPUT[1],
                "Config: ~/.config/gnoblin/devkit.kdl",
                "rev 4  reloaded 12 s ago",
                "0 problems",
                "Plugins: 1 loaded  1 off  0 failed",
                "  window-menu",
                "  tiler  off",
            ]
        );
        assert!(
            hud.toned(Tone::Warn).is_empty() && hud.toned(Tone::Bad).is_empty(),
            "all in range"
        );
        let keys: Vec<&str> = hud
            .toned(Tone::Key)
            .into_iter()
            .filter(|key| !key.trim().is_empty())
            .skip_while(|key| *key != label::CONFIG)
            .collect();
        assert_eq!(
            keys,
            [
                "Config: ",
                "rev ",
                "  reloaded ",
                " s ago",
                " problems",
                "Plugins: ",
                " loaded",
                " off",
                " failed",
                "tiler",
                "off",
                // The right column's one line in this view.
                "Frames: ",
            ],
            "labels, units and an off plugin are grey; the path, the numbers and the other names light"
        );
    }

    #[test]
    fn lines_that_were_not_read_are_left_out() {
        let now = Instant::now();
        let revision_only = SessionStatus {
            revision: Some(1),
            ..UNREAD.clone()
        };
        let plain = |lines: Vec<Line>| -> Vec<String> {
            lines
                .iter()
                .map(|line| line.iter().map(|run| run.text.as_str()).collect())
                .collect()
        };
        assert!(config_lines(&UNREAD, now, None, 40).is_empty());
        assert_eq!(
            plain(config_lines(&revision_only, now, None, 40)),
            ["rev 1"],
            "a revision with no change seen has no time; no file, no path and no problems"
        );
        assert_eq!(
            plain(plugin_lines(&[])),
            ["Plugins: 0 loaded  0 off  0 failed"],
            "a session with no plugin lists none"
        );
    }

    #[test]
    fn problems_are_yellow_and_a_refused_file_red() {
        let now = Instant::now();
        let with = |count, refused| SessionStatus {
            problems: Some(Problems { count, refused }),
            ..UNREAD.clone()
        };
        let toned = |status: &SessionStatus| -> Vec<(String, Tone)> {
            config_lines(status, now, None, 40)
                .concat()
                .into_iter()
                .map(|run| (run.text, run.tone))
                .collect()
        };
        assert_eq!(
            toned(&with(0, false)),
            [("0".to_owned(), Tone::Plain), (" problems".to_owned(), Tone::Key)]
        );
        // With no notes read, every problem is in the `+N more` line.
        assert_eq!(
            toned(&with(1, false)),
            [
                ("1".to_owned(), Tone::Warn),
                (" problem".to_owned(), Tone::Key),
                ("  +1 more".to_owned(), Tone::Key),
            ]
        );
        assert_eq!(
            toned(&with(3, true)),
            [
                ("3".to_owned(), Tone::Bad),
                (" problems".to_owned(), Tone::Key),
                ("  ".to_owned(), Tone::Key),
                ("refused".to_owned(), Tone::Bad),
                ("  +3 more".to_owned(), Tone::Key),
            ]
        );
    }

    #[test]
    fn a_time_since_is_written_at_the_unit_its_size_warrants() {
        let since = |seconds| since(Duration::from_secs(seconds));
        assert_eq!(since(0), ("0".to_owned(), " s"));
        assert_eq!(since(59), ("59".to_owned(), " s"));
        assert_eq!(since(60), ("1".to_owned(), " min"));
        assert_eq!(since(3599), ("59".to_owned(), " min"));
        assert_eq!(since(3600), ("1".to_owned(), " h"));
        assert_eq!(since(90_000), ("25".to_owned(), " h"));
    }

    #[test]
    fn a_path_under_the_home_is_written_from_a_tilde() {
        let home = Some(Path::new("/home/k"));
        let path = Path::new("/home/k/.config/gnoblin/config.kdl");
        assert_eq!(shown_path(path, home), "~/.config/gnoblin/config.kdl");
        assert_eq!(shown_path(Path::new("/home/k"), home), "~");
        assert_eq!(
            shown_path(Path::new("/home/kate/config.kdl"), home),
            "/home/kate/config.kdl"
        );
        assert_eq!(shown_path(path, None), path.display().to_string());
        assert_eq!(
            shown_path(path, Some(Path::new("/"))),
            path.display().to_string(),
            "a home at the root is no home"
        );
    }

    #[test]
    fn a_few_plugins_are_listed_down_one_column_and_more_down_two() {
        let few: Vec<PluginRow> = (1..=PLUGIN_ROWS).map(|n| row(&format!("p{n}"), "running")).collect();
        let lines = plugin_lines(&few);
        assert_eq!(lines.len(), 1 + PLUGIN_ROWS, "the count line and one a plugin");

        let many = [
            row("window-menu", "running"),
            row("tiler", "disabled"),
            row("clock", "failed"),
            row("dock", "running"),
            row("notes", "missing"),
            row("osd", "stopped"),
            PluginRow {
                status: "generation 2 is running\na reload is waiting (files changed)\n".to_owned(),
                ..row("keys", "running")
            },
        ];
        let lines = plugin_lines(&many);
        let text: Vec<String> = lines
            .iter()
            .map(|line| line.iter().map(|run| run.text.as_str()).collect())
            .collect();
        assert_eq!(
            text,
            [
                "Plugins: 3 loaded  2 off  2 failed",
                "  window-menu      notes  missing",
                "  tiler  off       osd  stopped",
                "  clock  failed    keys  reloading",
                "  dock",
            ],
            "seven plugins: four down the left, three down the right, in load order; a loaded one by its name alone"
        );
        let red: Vec<&str> = lines
            .iter()
            .flatten()
            .filter(|run| run.tone == Tone::Bad)
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(
            red,
            ["2", "notes", "missing", "clock", "failed"],
            "the failed count and the failed plugins"
        );
        let light: Vec<&str> = lines
            .iter()
            .skip(1)
            .flatten()
            .filter(|run| run.tone == Tone::Plain)
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(
            light,
            ["window-menu", "keys", "reloading", "dock"],
            "the loaded names, and a reload in progress"
        );
    }

    #[test]
    fn the_first_problems_are_listed_short_under_their_count() {
        let status = SessionStatus {
            problems: Some(Problems {
                count: 5,
                refused: false,
            }),
            notes: vec![
                Note {
                    place: "config.kdl:3".to_owned(),
                    text: "`compositr` is no core section and no bundled plugin has that name".to_owned(),
                },
                Note {
                    place: String::new(),
                    text: "short".to_owned(),
                },
                Note {
                    place: "conf.d/a.kdl:12".to_owned(),
                    text: "x".to_owned(),
                },
            ],
            ..UNREAD.clone()
        };
        let lines = config_lines(&status, Instant::now(), None, 40);
        let text: Vec<String> = lines
            .iter()
            .map(|line| line.iter().map(|run| run.text.as_str()).collect())
            .collect();
        assert_eq!(
            text,
            [
                "5 problems",
                "  config.kdl:3 `compositr` is no core s…",
                "  short",
                "  conf.d/a.kdl:12 x",
                "  +2 more",
            ],
            "three, each cut to the width, then how many more"
        );
        assert_eq!(text[1].chars().count(), 40);
        assert_eq!(cut("abc", 3), "abc");
        assert_eq!(cut("abcd", 3), "ab…");
    }

    #[test]
    fn a_session_with_no_new_frame_for_two_seconds_is_idle() {
        let start = Instant::now();
        let none = CpuShown::default();
        let busy = history(start, 16, 125);
        let last = start + Duration::from_millis(16 * 125);
        let fps = |now| hud(&view(Some(&busy), &none, now)).plain().0[1].clone();
        assert!(
            fps(last + Duration::from_millis(1900)).contains(" fps  16.0 ms"),
            "{}",
            fps(last + Duration::from_millis(1900))
        );
        assert_eq!(fps(last + Duration::from_secs(2)), "idle  16.0 ms  (2 s ago)");
        assert_eq!(
            hud(&view(None, &none, start)).plain().0[1],
            "idle",
            "no stream, no frame"
        );
    }

    fn text(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.iter().map(|run| run.text.as_str()).collect())
            .collect()
    }

    fn toned_runs(lines: &[Line], tone: Tone) -> Vec<&str> {
        lines
            .iter()
            .flatten()
            .filter(|run| run.tone == tone)
            .map(|run| run.text.as_str())
            .collect()
    }

    #[test]
    fn a_size_is_written_at_the_unit_its_size_warrants() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1023), "1023 B");
        assert_eq!(size_text(1024), "1 KB");
        assert_eq!(size_text(12 * 1024 + 5), "12 KB");
        assert_eq!(size_text(1 << 20), "1.0 MB");
        assert_eq!(size_text(8 << 20), "8.0 MB");
        assert_eq!(size_text(412 << 20), "412 MB");
        assert_eq!(size_text(1 << 30), "1.00 GB");
        assert_eq!(size_text(16 << 30), "16.00 GB");
    }

    #[test]
    fn gpu_memory_is_the_compositors_and_the_clients_against_the_budget() {
        let lines = gpu_memory_lines(&MEMORY);
        assert_eq!(
            text(&lines),
            [
                "GPU memory: 412 MB of 2.00 GB",
                "  targets 24 MB  scratch 12 MB  capture 8.0 MB",
                "  views 140 MB  staging 1.0 MB  clients 227 MB",
                "  evicted 12 MB  refused 0",
            ]
        );
        assert!(toned_runs(&lines, Tone::Warn).is_empty() && toned_runs(&lines, Tone::Bad).is_empty());

        let past_three_quarters = GpuMemory {
            total: 600 << 20,
            clients: 1000 << 20,
            refused: 3,
            ..MEMORY
        };
        let lines = gpu_memory_lines(&past_three_quarters);
        assert_eq!(
            toned_runs(&lines, Tone::Warn),
            ["1.56 GB", "3"],
            "the use and the refusals are yellow"
        );
        let past_nine_tenths = GpuMemory {
            clients: 1900 << 20,
            ..MEMORY
        };
        assert_eq!(toned_runs(&gpu_memory_lines(&past_nine_tenths), Tone::Bad), ["2.04 GB"]);
        let no_budget = GpuMemory { budget: 0, ..MEMORY };
        let lines = gpu_memory_lines(&no_budget);
        assert_eq!(text(&lines)[0], "GPU memory: 412 MB in use", "no budget, no range");
        assert!(toned_runs(&lines, Tone::Warn).is_empty());
    }

    #[test]
    fn the_focused_window_says_what_the_session_says_of_it() {
        let window = FocusedWindow {
            app_id: "org.example.Notes".to_owned(),
            title: "Quarterly notes".to_owned(),
            width: 640,
            height: 480,
            scale: Some(1.5),
            xwayland: Some(false),
            commit_rate: Some(59.5),
            unresponsive: false,
        };
        assert_eq!(
            text(&focused_window_lines(&window, 40)),
            [
                "Focus: org.example.Notes",
                "  Quarterly notes",
                "  640x480 @1.50  Wayland  59.5 commits/s"
            ]
        );
        let stuck = FocusedWindow {
            xwayland: Some(true),
            unresponsive: true,
            ..window.clone()
        };
        let lines = focused_window_lines(&stuck, 40);
        assert_eq!(text(&lines)[2], "  640x480 @1.50  X11  59.5 commits/s  unresponsive");
        assert_eq!(toned_runs(&lines, Tone::Bad), ["unresponsive"]);
        let sparse = FocusedWindow {
            app_id: String::new(),
            title: "Quarterly notes".to_owned(),
            scale: None,
            xwayland: None,
            commit_rate: None,
            ..window
        };
        assert_eq!(
            text(&focused_window_lines(&sparse, 10)),
            ["Focus: (no app id)", "  Quarter…", "  640x480"],
            "only what the session says; a title is cut to the width"
        );
    }

    #[test]
    fn the_counts_are_one_line_of_what_the_session_counts() {
        let all = SessionCounts {
            windows: Some(5),
            clients: Some(4),
            layer_surfaces: Some(2),
            popups: Some(1),
        };
        assert_eq!(
            text(&[counts_line(&all).expect("counts")]),
            ["Windows 5  Clients 4  Layers 2  Popups 1"]
        );
        let some = SessionCounts {
            clients: Some(0),
            popups: Some(7),
            ..SessionCounts::default()
        };
        assert_eq!(text(&[counts_line(&some).expect("counts")]), ["Clients 0  Popups 7"]);
        assert_eq!(counts_line(&SessionCounts::default()), None);
    }

    #[test]
    fn the_plugin_thread_shows_its_longest_turn_and_the_strikes() {
        let host = PluginHost {
            turn_max_ms: 12.5,
            turn_max_plugin: "dock".to_owned(),
            strikes: vec![("dock".to_owned(), 1), ("menu".to_owned(), 0), ("osd".to_owned(), 3)],
        };
        let lines = plugin_thread_lines(&host);
        assert_eq!(
            text(&lines),
            ["Plugin thread: 12.5 ms longest (dock)", "  strikes: dock 1  osd 3"]
        );
        assert_eq!(toned_runs(&lines, Tone::Warn), ["1"], "a strike is yellow");
        assert_eq!(
            toned_runs(&lines, Tone::Bad),
            ["3"],
            "the strikes that degrade a plugin are red"
        );

        let half_the_budget = PluginHost {
            turn_max_ms: 1200.0,
            ..host.clone()
        };
        assert_eq!(
            toned_runs(&plugin_thread_lines(&half_the_budget), Tone::Warn)[0],
            "1200"
        );
        let past_it = PluginHost {
            turn_max_ms: 2500.0,
            ..host
        };
        assert_eq!(toned_runs(&plugin_thread_lines(&past_it), Tone::Bad)[0], "2500");

        let idle = PluginHost {
            strikes: vec![("dock".to_owned(), 0)],
            ..PluginHost::default()
        };
        assert_eq!(
            text(&plugin_thread_lines(&idle)),
            ["Plugin thread: idle", "  no strikes"]
        );
    }

    #[test]
    fn the_pointer_and_the_keyboard_are_shown_where_the_session_says() {
        let seat = Seat {
            pointer_output: "HEADLESS-1".to_owned(),
            pointer_x: 412.4,
            pointer_y: 300.6,
            pointer_surface: "window".to_owned(),
            pointer_owner_kind: "client".to_owned(),
            pointer_owner: "org.example.Notes".to_owned(),
            keyboard_layout: "us".to_owned(),
            modifiers: vec!["shift".to_owned(), "ctrl".to_owned()],
        };
        assert_eq!(
            text(&input_lines(&seat)),
            [
                "Pointer: HEADLESS-1  412, 301",
                "  over window  client org.example.Notes",
                "Keyboard: us  shift  ctrl"
            ]
        );
        let on_nothing = Seat {
            pointer_surface: "none".to_owned(),
            pointer_owner_kind: "none".to_owned(),
            pointer_owner: String::new(),
            modifiers: Vec::new(),
            ..seat.clone()
        };
        assert_eq!(
            text(&input_lines(&on_nothing)),
            ["Pointer: HEADLESS-1  412, 301", "  over nothing", "Keyboard: us"]
        );
        let off_screen = Seat {
            pointer_output: String::new(),
            ..seat
        };
        assert_eq!(
            text(&input_lines(&off_screen)),
            ["Keyboard: us  shift  ctrl"],
            "a pointer on no output has no lines"
        );
    }

    #[test]
    fn the_host_gpu_line_has_only_what_the_driver_gives() {
        let all = HostGpu {
            busy_percent: Some(37),
            vram_used: Some(1 << 30),
            vram_total: Some(16 << 30),
            temperature: Some(64.2),
        };
        assert_eq!(
            text(&[host_gpu_line(&all).expect("a line")]),
            ["Host GPU: 37% busy  VRAM 1.00 GB / 16.00 GB  64 °C"]
        );
        let busy_only = HostGpu {
            busy_percent: Some(5),
            ..HostGpu::default()
        };
        assert_eq!(
            text(&[host_gpu_line(&busy_only).expect("a line")]),
            ["Host GPU: 5% busy"]
        );
        let memory_only = HostGpu {
            vram_used: Some(512 << 20),
            ..HostGpu::default()
        };
        assert_eq!(
            text(&[host_gpu_line(&memory_only).expect("a line")]),
            ["Host GPU: VRAM 512 MB"]
        );
        assert_eq!(host_gpu_line(&HostGpu::default()), None);
    }

    #[test]
    fn the_leak_watch_says_how_far_memory_moved_and_what_else_a_leak_grows() {
        let leak = LeakFigures {
            open_files: Some(84),
            threads: Some(31),
        };
        let history = [300 * 1024, 304 * 1024, 312 * 1024];
        assert_eq!(
            text(&leak_lines(&history, &leak, Some(2))),
            [
                "Compositor: 312 MB  +12 MB in 10 s",
                "files 84  threads 31  retired libs 2"
            ]
        );
        assert_eq!(
            text(&leak_lines(&[312 * 1024, 300 * 1024], &LeakFigures::default(), None)),
            ["Compositor: 300 MB  -12 MB in 5 s"],
            "memory that fell, and no count that is known"
        );
        assert_eq!(
            text(&leak_lines(&[312 * 1024], &LeakFigures::default(), None)),
            ["Compositor: 312 MB"],
            "one reading has no change yet"
        );
        assert!(leak_lines(&[], &LeakFigures::default(), None).is_empty());
        assert_eq!(
            text(&leak_lines(&[], &leak, None)),
            ["files 84  threads 31"],
            "the counts need no history"
        );
    }

    #[test]
    fn the_memory_chart_starts_below_the_lowest_reading_so_a_slow_climb_shows() {
        assert_eq!(memory_chart(&[]), None);
        let history: Vec<u64> = (0..120).map(|step| (300 * 1024) + step * 100).collect();
        let chart = memory_chart(&history).expect("a chart");
        assert_eq!(chart.bars.len(), 120);
        assert_eq!(chart.slots, LEAK_HISTORY);
        assert!(chart.floor > 250.0 && chart.floor <= 300.0, "{}", chart.floor);
        assert!(chart.top > 311.0 && chart.top < 330.0, "{}", chart.top);
        let flat = memory_chart(&[300 * 1024; 4]).expect("a chart");
        assert!(flat.floor < 300.0 && flat.top > 300.0, "a flat line still has a range");
    }

    #[test]
    fn the_log_tail_colours_the_level_and_cuts_long_messages() {
        let entries = [
            LogEntry {
                level: LogLevel::Warn,
                text: "compositor/render a buffer was refused".to_owned(),
            },
            LogEntry {
                level: LogLevel::Error,
                text: "plugins/dock the plugin failed to load ".repeat(4),
            },
        ];
        let lines = log_lines(&entries);
        let shown = text(&lines);
        assert_eq!(shown[0], "WARN compositor/render a buffer was refused");
        assert!(
            shown[1].starts_with("ERROR plugins/dock the plugin failed"),
            "{shown:?}"
        );
        assert_eq!(shown[1].chars().count(), LOG_WIDTH, "cut to the width");
        assert!(shown[1].ends_with('…'));
        assert_eq!(toned_runs(&lines, Tone::Warn), ["WARN"]);
        assert_eq!(toned_runs(&lines, Tone::Bad), ["ERROR"]);
        assert!(log_lines(&[]).is_empty());
    }

    #[test]
    fn the_compact_plugins_panel_lists_only_the_plugins_that_are_not_well() {
        let rows = [
            row("window-menu", "running"),
            row("tiler", "disabled"),
            row("clock", "failed"),
            row("dock", "running"),
            row("notes", "missing"),
            row("osd", "stopped"),
            row("keys", "running"),
        ];
        let lines = compact_plugin_lines(&rows);
        assert_eq!(
            text(&lines),
            [
                "Plugins: 3 loaded  2 off  2 failed",
                "  tiler  off",
                "  clock  failed",
                "  notes  missing",
                "  osd  stopped",
            ]
        );
        assert_eq!(
            toned_runs(&lines, Tone::Bad),
            ["2", "clock", "failed", "notes", "missing"]
        );
        assert_eq!(
            text(&compact_plugin_lines(&rows[..1])),
            ["Plugins: 1 loaded  0 off  0 failed"],
            "all well: the counts only"
        );
    }

    #[test]
    fn the_draw_chart_is_a_bar_a_period_against_the_refresh_period() {
        let none = CpuShown::default();
        let start = Instant::now();
        let draw = [1.0_f32, 9.0, 20.0];
        let with = HudView {
            draw_history: &draw,
            ..view(None, &none, start)
        };
        let chart = draw_chart(&with).expect("a chart");
        assert_eq!(
            chart.bars,
            [
                Some((1.0, Tone::Plain)),
                Some((9.0, Tone::Warn)),
                Some((20.0, Tone::Bad))
            ],
            "yellow past half a 60 Hz period, red past all of it"
        );
        assert!((chart.top - 1000.0 / 30.0).abs() < 1e-3, "two periods: {}", chart.top);
        assert_eq!(
            chart.guides.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>(),
            ["60 FPS"]
        );
        assert_eq!(draw_chart(&view(None, &none, start)), None, "nothing published yet");
        let unknown_refresh = HudView {
            refresh: None,
            draw_history: &draw,
            ..view(None, &none, start)
        };
        let chart = draw_chart(&unknown_refresh).expect("a chart");
        assert_eq!(chart.top, 40.0, "room above the longest draw");
        assert!(chart.guides.is_empty());
        assert!(chart.bars.iter().flatten().all(|(_, tone)| *tone == Tone::Plain));
    }

    #[test]
    fn only_the_panels_the_layout_shows_and_has_figures_for_are_in_the_overlay() {
        let rich = Rich::new();
        let start = Instant::now();
        let mut layout = Layout::default();
        for panel in Panel::ALL {
            layout.set_on(panel, false);
        }
        for panel in [
            Panel::GpuMemory,
            Panel::LogTail,
            Panel::FocusedWindow,
            Panel::SessionCounts,
            Panel::PluginThread,
            Panel::Input,
            Panel::HostGpu,
            Panel::LeakWatch,
            Panel::DrawChart,
            Panel::PluginsCompact,
            // On, but with no figures: no frame yet, no memory read.
            Panel::FrameChart,
        ] {
            layout.set_on(panel, true);
        }
        let shown = |layout: &Layout, gpu: Option<GpuMemory>, figures: &SessionFigures| {
            let view = HudView {
                layout,
                gpu_memory: gpu,
                figures,
                draw_history: &rich.draw,
                log: &rich.log,
                status: &rich.status,
                ..view(None, &rich.cpu, start)
            };
            hud(&view).panels.iter().map(|body| body.panel).collect::<Vec<_>>()
        };
        assert_eq!(
            shown(&layout, Some(MEMORY), &rich.figures),
            [
                Panel::PluginsCompact,
                Panel::FocusedWindow,
                Panel::SessionCounts,
                Panel::PluginThread,
                Panel::Input,
                Panel::GpuMemory,
                Panel::HostGpu,
                Panel::LeakWatch,
                Panel::LogTail,
                Panel::DrawChart,
            ],
            "in the order panels stack in; the frame chart has no frames"
        );
        assert_eq!(
            shown(&layout, None, &NO_FIGURES),
            [
                Panel::PluginsCompact,
                Panel::HostGpu,
                Panel::LeakWatch,
                Panel::LogTail,
                Panel::DrawChart
            ],
            "a session that says nothing of memory, the window, the counts, the plugin thread or the seat has none"
        );
        let leak = hud(&HudView {
            layout: &layout,
            status: &rich.status,
            ..view(None, &rich.cpu, start)
        });
        let body = leak.body(Panel::LeakWatch).expect("the leak watch");
        assert!(
            matches!(body.blocks.as_slice(), [Block::Lines(_), Block::Chart(_)]),
            "its text, then its chart"
        );
        assert_eq!(
            leak.lines_of(Panel::LeakWatch)[1],
            "files 84  threads 31",
            "no plugin row says anything of retired libraries"
        );
    }

    /// Every rectangle is inside `area` and no two overlap.
    fn assert_tidy(drawn: &Drawn, area: Rect) {
        for (index, (panel, rect)) in drawn.panels.iter().enumerate() {
            assert!(area.contains_rect(*rect), "{panel:?} {rect:?} is outside {area:?}");
            for (other, rect_other) in &drawn.panels[index + 1..] {
                assert!(!overlap(*rect, *rect_other), "{panel:?} and {other:?} overlap");
            }
        }
    }

    #[test]
    fn a_layout_using_all_six_slots_paints_each_where_its_slot_is_and_nothing_overlaps() {
        let ctx = egui::Context::default();
        crate::style::apply(&ctx);
        let mut layout = Layout::default();
        for panel in Panel::ALL {
            layout.set_on(panel, false);
        }
        for (panel, slot) in [
            (Panel::Session, Slot::TopLeft),
            (Panel::Config, Slot::TopLeft),
            (Panel::System, Slot::TopRight),
            (Panel::GpuMemory, Slot::TopRight),
            (Panel::FocusedWindow, Slot::LeftMiddle),
            (Panel::Input, Slot::LeftMiddle),
            (Panel::PluginThread, Slot::RightMiddle),
            (Panel::LogTail, Slot::RightMiddle),
            (Panel::FrameChart, Slot::BottomLeft),
            (Panel::LeakWatch, Slot::BottomLeft),
            (Panel::CpuChart, Slot::BottomRight),
            (Panel::DrawChart, Slot::BottomRight),
        ] {
            layout.set_on(panel, true);
            layout.set_slot(panel, slot);
        }
        let size = Vec2::new(1000.0, 800.0);
        let (_, _, drawn) = frame_of(&ctx, size, &layout, Vec::new());
        let area = Rect::from_min_size(Pos2::ZERO, size);
        assert_eq!(drawn.panels.len(), 12, "every panel fits a picture this big");
        assert_tidy(&drawn, area);
        let at = |panel| drawn.rect(panel).expect("painted");
        assert_eq!(at(Panel::Session).min, Pos2::new(INSET, INSET));
        assert_eq!(at(Panel::Config).min.y, at(Panel::Session).max.y, "stacked down");
        assert_eq!(at(Panel::System).max.x, 1000.0 - INSET);
        assert_eq!(at(Panel::GpuMemory).min.y, at(Panel::System).max.y);
        // Bottom slots stack up from the corner, in the order of the panels: the leak watch before the frame chart.
        assert_eq!(at(Panel::LeakWatch).max.y, 800.0 - INSET);
        assert_eq!(at(Panel::LeakWatch).min.x, INSET);
        assert!(at(Panel::FrameChart).max.y < at(Panel::LeakWatch).min.y, "stacked up");
        assert_eq!(at(Panel::DrawChart).max, Pos2::new(1000.0 - INSET, 800.0 - INSET));
        assert!(at(Panel::CpuChart).max.y < at(Panel::DrawChart).min.y);
        let left = at(Panel::FocusedWindow).union(at(Panel::Input));
        assert!((left.center().y - 400.0).abs() <= 1.0, "centred: {left:?}");
        assert_eq!(left.min.x, INSET);
        let right = at(Panel::PluginThread).union(at(Panel::LogTail));
        assert!((right.center().y - 400.0).abs() <= 1.0, "centred: {right:?}");
        assert_eq!(right.max.x, 1000.0 - INSET);
    }

    #[test]
    fn a_small_window_drops_panels_it_has_no_room_for_and_overlaps_none() {
        let ctx = egui::Context::default();
        crate::style::apply(&ctx);
        let mut layout = Layout::default();
        layout.set_on(Panel::PluginsCompact, true);
        layout.set_on(Panel::FocusedWindow, true);
        layout.set_on(Panel::GpuMemory, true);
        for size in [
            Vec2::new(420.0, 260.0),
            Vec2::new(300.0, 200.0),
            Vec2::new(200.0, 120.0),
        ] {
            let (_, _, drawn) = frame_of(&ctx, size, &layout, Vec::new());
            assert_tidy(&drawn, Rect::from_min_size(Pos2::ZERO, size));
        }
        // 160 high: the session, the output and the configuration (9 lines, 126 points) fit in the 152 left after the
        // inset; the plugins (4 lines more) do not, and the compact plugins after them go with them.
        let (_, _, small) = frame_of(&ctx, Vec2::new(420.0, 160.0), &layout, Vec::new());
        assert!(
            small.rect(Panel::Session).is_some(),
            "the first panel of the top left stays"
        );
        assert!(small.rect(Panel::Config).is_some());
        assert!(small.rect(Panel::Plugins).is_none(), "no room for the plugins");
        assert!(
            small.rect(Panel::PluginsCompact).is_none(),
            "the last of the stack goes first"
        );
    }

    #[test]
    fn the_labels_of_a_chart_header_never_touch_whatever_their_width() {
        // Roomy: min at the left, max at the right, avg centred.
        assert_eq!(
            header_places([60.0, 60.0, 60.0], 240.0),
            [Some(0.0), Some(90.0), Some(180.0)]
        );
        // Wide figures (the three together are 3 x 70 of 240, and the avg would sit 5 points off the max): avg is left out.
        let places = header_places([90.0, 90.0, 90.0], 240.0);
        assert_eq!(places, [Some(0.0), None, Some(150.0)]);
        // No room for min and max side by side: the max alone, against the right edge.
        assert_eq!(header_places([130.0, 40.0, 120.0], 240.0), [None, None, Some(120.0)]);
        // Whatever fits is at least HEADER_GAP apart.
        for least in [10.0, 40.0, 70.0, 100.0] {
            for mean in [10.0, 40.0, 70.0, 100.0] {
                for most in [10.0, 40.0, 70.0, 100.0] {
                    let widths = [least, mean, most];
                    let places = header_places(widths, 240.0);
                    let shown: Vec<(f32, f32)> = places
                        .iter()
                        .zip(widths)
                        .filter_map(|(place, width)| place.map(|x| (x, x + width)))
                        .collect();
                    for pair in shown.windows(2) {
                        assert!(pair[1].0 - pair[0].1 >= HEADER_GAP, "{widths:?} gave {places:?}");
                    }
                    assert!(places[2].is_some(), "the max is always shown");
                }
            }
        }
    }

    #[test]
    fn a_frame_chart_with_no_interval_to_draw_is_not_drawn() {
        let none = CpuShown::default();
        let start = Instant::now();
        let one = history(start, 16, 1);
        let with_one = view(Some(&one), &none, start + Duration::from_millis(20));
        assert_eq!(frame_chart(&with_one), None, "one frame has no interval before it");
        let mut gaps = FrameHistory::new(start);
        gaps.record(start + Duration::from_millis(500), Duration::ZERO, 1);
        gaps.record(start + Duration::from_millis(1500), Duration::ZERO, 2);
        gaps.record(start + Duration::from_millis(2500), Duration::ZERO, 3);
        let with_gaps = view(Some(&gaps), &none, start + Duration::from_millis(2600));
        assert_eq!(frame_chart(&with_gaps), None, "gaps of a still session only");
        let two = history(start, 16, 2);
        let with_two = view(Some(&two), &none, start + Duration::from_millis(40));
        assert_eq!(frame_chart(&with_two).map(|chart| chart.bars.len()), Some(1));
    }
}
