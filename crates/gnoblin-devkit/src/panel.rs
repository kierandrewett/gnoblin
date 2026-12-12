//! The stats overlay, after Minecraft's F3 debug screen: plain lines of monospace text, each on a tight dark
//! translucent strip of its own with a light shadow, and two charts with proper axes. No panel, no titles; colour only
//! in the charts and in a bad value (yellow, or red when worse).
//!
//! - Top left, the session: `Gnoblin devkit <version>`; `58 fps  16.6 ms` (the frames the window showed in the last
//!   second, then their mean interval over the last two seconds, worked out only while frames arrive at
//!   [`stats::ACTIVE_RATE`] a second or more and kept with its age afterwards); `draw 0.92 ms  show 0.65 ms` (the
//!   compositor's mean draw time over the last period it published, the IPC `output` object's `frame_*`, and what
//!   putting a frame on screen took the window); `missed 2 / 1200` (frames presented a refresh late, of all it
//!   presented); the output's two lines ([`gnoblin_client::display`]); then the session's configuration
//!   ([`config_lines`]): `Config: ~/.config/gnoblin/devkit.kdl`, `rev 4  reloaded 12 s ago` and `0 problems`; then its
//!   plugins ([`plugin_lines`]): `Plugins: 7 loaded  1 off  0 failed` and a line for each plugin with its state, in
//!   two columns when there are more than [`PLUGIN_ROWS`]. Both are read by the session thread once a
//!   [`gnoblin_devkit::status::POLL`] while the overlay is shown ([`gnoblin_devkit::status`]).
//! - Top right, right-aligned, the system: `Renderer:`, `GPU:` and `Driver:` as the session reports them
//!   (`renderer_*`); `CPU: 18% compositor  9% devkit` (shares of one core) and `Mem: 312 MB compositor  85 MB devkit`
//!   (resident memory), read from `/proc` once a second while the overlay is shown; `Frames:` how frames reach the
//!   window; `Input grabbed`, or `Input grab refused` in yellow, while *Grab input* is on ([`stats::Grab`]).
//! - Bottom left, the frame-time chart: one bar per frame the window showed, newest at the right, green on time, yellow
//!   a refresh late, red two or more late ([`lateness`]), grey for a gap of a still session; lines at the refresh's
//!   frame time and twice it, labelled `60 FPS` and `30 FPS` from the output's real refresh; `min`, `avg` and `max`
//!   above.
//! - Bottom right, the compositor's CPU over the last minute, one bar a reading, styled the same, with lines at 50 %
//!   and 100 % of a core.
//!
//! A value that is not known is not shown, and a line with nothing known is absent. It is an overlay, not a window: it
//! is painted on a layer of its own above the stream after the stream has taken its input and allocates no widget, so
//! a press, a scroll or a key over it goes to the session as if it were not there. *Show stats* in the menu and
//! Ctrl+Shift+F12 show and hide all of it; that is kept in `$XDG_STATE_HOME/gnoblin/devkit-state`
//! ([`stats::DevkitMemory`], which the window keeps).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, FontId, Galley, Pos2, Rect, Stroke, Vec2};
use gnoblin_client::wire::PluginRow;
use gnoblin_devkit::launch;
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

/// The last CPU and memory readings: shares of one core in percent, resident memory in KiB.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuShown {
    pub devkit: Option<f64>,
    pub compositor: Option<f64>,
    pub devkit_kib: Option<u64>,
    pub compositor_kib: Option<u64>,
    /// The compositor's shares of the last minute, oldest first, one a reading.
    pub compositor_history: Vec<f64>,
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

/// The overlay's two columns of text.
#[derive(Clone, Debug, PartialEq)]
pub struct Hud {
    /// Top left: the session.
    pub left: Vec<Line>,
    /// Top right, right-aligned: the system.
    pub right: Vec<Line>,
}

#[cfg(test)]
impl Hud {
    /// Each column's lines as plain text.
    #[must_use]
    pub fn plain(&self) -> (Vec<String>, Vec<String>) {
        let text = |lines: &[Line]| -> Vec<String> {
            lines
                .iter()
                .map(|line| line.iter().map(|run| run.text.as_str()).collect())
                .collect()
        };
        (text(&self.left), text(&self.right))
    }

    /// Every run with `tone`, in order.
    #[must_use]
    pub fn toned(&self, tone: Tone) -> Vec<&str> {
        self.left
            .iter()
            .chain(&self.right)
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

/// The session's plugins: `Plugins: 7 loaded  1 off  0 failed` (a reloading plugin counts as loaded, a failed count
/// above 0 is red), then each plugin ([`plugin_cell`]) in load order, down one column, or down two side by side when
/// there are more than [`PLUGIN_ROWS`]. The first column is padded so the second lines up.
#[must_use]
pub fn plugin_lines(rows: &[PluginRow]) -> Vec<Line> {
    let entries: Vec<(&str, PluginState, &str)> = rows
        .iter()
        .map(|row| {
            let (state, word) = PluginState::of(row);
            (row.name.as_str(), state, word)
        })
        .collect();
    let count = |wanted: &[PluginState]| entries.iter().filter(|(_, state, _)| wanted.contains(state)).count();
    let loaded = count(&[PluginState::Loaded, PluginState::Reloading]);
    let off = count(&[PluginState::Off]);
    let failed = count(&[PluginState::Failed]);
    let mut lines = vec![vec![
        key(label::PLUGINS),
        plain(loaded.to_string()),
        key(label::LOADED),
        key("  "),
        plain(off.to_string()),
        key(label::OFF),
        key("  "),
        toned(failed.to_string(), if failed > 0 { Tone::Bad } else { Tone::Plain }),
        key(label::FAILED),
    ]];
    let height = if entries.len() > PLUGIN_ROWS {
        entries.len().div_ceil(2)
    } else {
        entries.len()
    };
    let (first, second) = entries.split_at(height);
    let cell = |&(name, state, word): &(&str, PluginState, &str)| plugin_cell(name, state, word);
    let width = first.iter().map(|entry| cell(entry).1).max().unwrap_or(0);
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

/// The overlay's text for `view`: measured values only, bad ones toned, unknown ones absent.
#[must_use]
pub fn hud(view: &HudView<'_>) -> Hud {
    let period = view.refresh.map(|refresh| 1000.0 / f64::from(refresh));
    let mut left = vec![vec![key(label::DEVKIT), plain(env!("CARGO_PKG_VERSION"))]];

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
    left.push(fps);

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
        left.push(timing);
    }
    if let Some(frames) = view.frames {
        let missed = match frames.missed {
            0 => Tone::Plain,
            // More than one in a hundred.
            missed if missed.saturating_mul(100) > frames.presented => Tone::Bad,
            _ => Tone::Warn,
        };
        left.push(vec![
            key(label::MISSED),
            toned(frames.missed.to_string(), missed),
            key(label::OF),
            plain(frames.presented.to_string()),
        ]);
    }
    left.extend(view.output.iter().map(|line| output_runs(line)));
    let width = view
        .output
        .iter()
        .map(|line| chars(line))
        .max()
        .unwrap_or(0)
        .max(NOTE_WIDTH);
    left.extend(config_lines(view.status, view.now, view.home, width));
    if let Some(plugins) = &view.status.plugins {
        left.extend(plugin_lines(plugins));
    }

    let mut right = Vec::new();
    if let Some(renderer) = view.renderer {
        // Software drawing where a GPU renderer was asked for: the session fell back.
        let fell_back = view.gpu_asked && renderer.kind == "software";
        right.push(vec![
            key(label::RENDERER),
            toned(renderer.name(), if fell_back { Tone::Warn } else { Tone::Plain }),
        ]);
        if !renderer.device.is_empty() {
            right.push(vec![key(label::GPU), plain(renderer.device.clone())]);
        }
        if let Some(driver) = renderer.driver_line() {
            right.push(vec![key(label::DRIVER), plain(driver)]);
        }
    }
    let cpu = &view.cpu;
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
        right.push(shares);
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
        right.push(memory);
    }
    if let Some(path) = view.path {
        right.push(vec![key(label::FRAMES), plain(path.label())]);
    }
    // A grab the desktop refused is yellow; none is shown while the grab is off.
    if let Some(text) = view.grab.label() {
        let tone = if view.grab == Grab::Asked {
            Tone::Warn
        } else {
            Tone::Plain
        };
        right.push(vec![toned(text, tone)]);
    }
    Hud { left, right }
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

/// A chart: its bars oldest first and their pitch, its top value, its guide lines (label and value), the unit after
/// min, avg and max, and the precision they are written at.
struct Chart {
    bars: Vec<Bar>,
    /// The bars the chart has room for: those not read yet show as empty slots left of the oldest.
    slots: usize,
    pitch: f32,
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
    let y = |value: f32| bars.max.y - (value.min(chart.top) / chart.top) * bars.height();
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
        // Left, centre and right across the band, as a share of the room the text leaves.
        let texts = [
            (least, label::MIN, 0.0),
            (mean, label::AVG, 0.5),
            (most, label::MAX, 1.0),
        ];
        for (value, word, along) in texts {
            let line = [
                plain(format!("{value:.decimals$}")),
                key(format!("{}{word}", chart.unit)),
            ];
            let galley = layout(painter, &line, SMALL);
            let x = rect.min.x + 2.0 + (rect.width() - 4.0 - galley.size().x) * along;
            shadowed(painter, Pos2::new(x.round(), rect.min.y + 1.0), galley);
        }
    }
}

/// Where the overlay painted: its two text columns and its two charts (absent before they have anything to show).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drawn {
    pub left: Rect,
    pub right: Rect,
    pub frames: Option<Rect>,
    pub cpu: Option<Rect>,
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
    let left = paint_column(&painter, &hud.left, area.min.x + INSET, area.min.y + INSET, false);
    let right = paint_column(&painter, &hud.right, area.max.x - INSET, area.min.y + INSET, true);

    let size = Vec2::new(CHART_WIDTH, CHART_HEAD + CHART_HEIGHT);
    let bottom = area.max.y - INSET - size.y;
    let frames = view
        .history
        .filter(|history| !history.samples().is_empty())
        .map(|history| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = (CHART_WIDTH / FRAME_BAR) as usize;
            let bars = frame_bars(history, count, view.refresh);
            let chart = Chart {
                top: frame_top(&bars, view.refresh),
                bars,
                slots: 0,
                pitch: FRAME_BAR,
                guides: frame_guides(view.refresh),
                unit: label::MS,
                decimals: 1,
            };
            let rect = Rect::from_min_size(Pos2::new(area.min.x + INSET, bottom), size);
            paint_chart(&painter, rect, &chart);
            rect
        });
    let history = &view.cpu.compositor_history;
    let cpu = (!history.is_empty()).then(|| {
        let most = history.iter().copied().fold(0.0, f64::max);
        #[allow(clippy::cast_possible_truncation)]
        let chart = Chart {
            bars: history.iter().map(|&share| Some((share as f32, Tone::Plain))).collect(),
            slots: CPU_HISTORY,
            pitch: CPU_BAR,
            // A core at the top, 50 % at mid-height; more when the compositor uses more than a core.
            top: ((most / 50.0).ceil() * 50.0).max(100.0) as f32,
            guides: [100_u16, 50]
                .map(|share| (format!("{share}{}", label::CPU_GUIDE), f32::from(share)))
                .to_vec(),
            unit: "%",
            decimals: 0,
        };
        let rect = Rect::from_min_size(Pos2::new(area.max.x - INSET - size.x, bottom), size);
        paint_chart(&painter, rect, &chart);
        rect
    });
    Drawn {
        left,
        right,
        frames,
        cpu,
    }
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
    shown: CpuShown,
}

impl Cpu {
    /// Reads the CPU times and memory once [`CPU_PERIOD`] has passed since the last reading.
    fn sample(&mut self, now: Instant, root: Option<u32>) {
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
            }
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
    /// and has the window drawn again after [`REFRESH`].
    pub fn tick(&mut self, ctx: &egui::Context, now: Instant, root: Option<u32>) {
        self.cpu.sample(now, root);
        ctx.request_repaint_after(REFRESH);
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_devkit::status::{Note, Problems};

    use super::*;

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

    /// One frame of an 800x600 window whose whole area is the stream (a click-and-drag response, as the window's) with
    /// the overlay painted over it, with `events`; answers whether the stream was clicked and hovered, and the overlay.
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>) -> (bool, bool, Drawn) {
        let start = Instant::now();
        let busy = history(start, 16, 60);
        let renderer = renderer();
        let cpu = CpuShown {
            devkit: Some(3.0),
            compositor: Some(40.0),
            compositor_history: vec![30.0, 40.0],
            ..CpuShown::default()
        };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events,
            ..egui::RawInput::default()
        };
        let mut shown = None;
        let mut output = ctx.run_ui(input, |ui| {
            let area = ui.max_rect();
            let stream = ui.allocate_rect(area, egui::Sense::click_and_drag());
            let view = HudView {
                frames: Some(FRAMES),
                renderer: Some(&renderer),
                ..view(Some(&busy), &cpu, start + Duration::from_millis(16 * 60))
            };
            let drawn = paint(ui.ctx(), area, &view);
            shown = Some((stream.clicked(), stream.hovered(), drawn));
        });
        output.textures_delta.clear();
        shown.expect("painted")
    }

    #[test]
    fn the_overlay_takes_no_input_and_keeps_to_the_corners() {
        let ctx = egui::Context::default();
        crate::style::apply(&ctx);
        let (_, _, drawn) = frame(&ctx, Vec::new());
        assert_eq!(drawn.left.min, Pos2::new(INSET, INSET), "the session at the top left");
        assert_eq!(drawn.left.height(), LINE * 6.0, "six lines whose strips touch");
        assert_eq!(
            (drawn.right.max.x, drawn.right.min.y),
            (800.0 - INSET, INSET),
            "the system at the top right"
        );
        let frames = drawn.frames.expect("a frame chart");
        assert_eq!(
            (frames.min.x, frames.max.y),
            (INSET, 600.0 - INSET),
            "the frame chart at the bottom left"
        );
        assert_eq!(frames.size(), Vec2::new(CHART_WIDTH, CHART_HEAD + CHART_HEIGHT));
        let cpu = drawn.cpu.expect("a CPU chart");
        assert_eq!(
            cpu.max,
            Pos2::new(800.0 - INSET, 600.0 - INSET),
            "the CPU chart at the bottom right"
        );

        let at = drawn.left.center();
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
}
