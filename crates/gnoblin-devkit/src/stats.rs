//! The numbers of the devkit's stats overlay, without the overlay: each output's recent cast frames, what they cost the
//! window, the CPU the devkit and the session use, and how the overlay was left.
//!
//! - [`FrameHistory`] keeps the frames the window showed in the last [`GRAPH_SPAN`] (a ring buffer by time, at most
//!   [`MAX_SAMPLES`] long): when each arrived, the interval since the one before and how long the window took to put it
//!   on screen (an upload of shared memory, or a copy on the GPU), and the receiver's count of frames that arrived, so
//!   the frames the window replaced before it showed them are known too. [`FrameHistory::summary`] works out the frame
//!   rate and the intervals' and costs' mean, 95th percentile and maximum.
//! - [`CpuMeter`] turns the CPU time `/proc/PID/stat` reports into a share of one core between two readings.
//! - [`PanelState`] is the overlay's open state, corner and detail, kept in the devkit's state file between runs.
//! - [`CompositorFrames`] and [`RendererReport`] are what the session itself reports of an output: its own frame timing
//!   and what draws it, from the IPC's `output` object.
//!
//! Everything here is plain data and arithmetic, so the tests drive it with made-up times.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How far back the graph and the summary look.
pub const GRAPH_SPAN: Duration = Duration::from_secs(10);

/// The most frames a history keeps: [`GRAPH_SPAN`] at 240 frames a second.
pub const MAX_SAMPLES: usize = 2400;

/// The clock ticks a second of `/proc/PID/stat`'s CPU times (`USER_HZ`, which Linux fixes at 100 on every architecture
/// whatever the kernel's own tick rate).
pub const USER_HZ: u64 = 100;

/// One frame the window showed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameSample {
    /// When it was shown, from the history's start.
    pub at: Duration,
    /// The time since the frame shown before it, in milliseconds; `None` for the first.
    pub interval_ms: Option<f32>,
    /// How long the window took to put it on screen, in milliseconds.
    pub present_ms: f32,
    /// The receiver's count of frames that arrived, when this one was taken.
    pub received: u64,
}

/// What the frames of the last [`GRAPH_SPAN`] came to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameSummary {
    /// Frames shown in the span.
    pub frames: usize,
    /// Frames shown a second, over the span from the first to the last.
    pub fps: f64,
    /// The intervals between frames, in milliseconds: mean, 95th percentile and the longest.
    pub interval: Spread,
    /// What putting a frame on screen cost the window, in milliseconds: mean, 95th percentile and the longest.
    pub present: Spread,
    /// Frames that arrived in the span but were replaced by a newer one before the window showed them.
    pub skipped: u64,
}

/// The mean, the 95th percentile and the maximum of some values.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spread {
    pub mean: f64,
    pub p95: f64,
    pub max: f64,
}

impl Spread {
    /// The spread of `values`; zeros when there are none.
    #[must_use]
    pub fn of(values: &[f32]) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        let mut sorted: Vec<f64> = values.iter().copied().map(f64::from).collect();
        sorted.sort_by(f64::total_cmp);
        let count = sorted.len();
        let mean = sorted.iter().sum::<f64>() / count_f64(count);
        // The nearest-rank percentile: the smallest value at least 95 % of the values are not above.
        let rank = (count * 95).div_ceil(100).clamp(1, count);
        Self {
            mean,
            p95: sorted[rank - 1],
            max: sorted[count - 1],
        }
    }
}

/// A count as a float. A history holds at most [`MAX_SAMPLES`] values, which an `f64` holds exactly.
#[allow(clippy::cast_precision_loss)]
fn count_f64(count: usize) -> f64 {
    count as f64
}

/// Milliseconds of a duration, for the graph.
#[allow(clippy::cast_possible_truncation)]
fn millis(duration: Duration) -> f32 {
    (duration.as_secs_f64() * 1000.0) as f32
}

/// The span the frame-time numbers cover: the frames that arrived in the last two seconds.
pub const RECENT: Duration = Duration::from_secs(2);

/// The fewest new frames a second over [`RECENT`] for which frame times are worked out. The cast sends a frame only
/// when the output drew a new picture, so a session that draws now and then sends a few frames with long gaps between
/// them, and their intervals are the gaps between pictures, not frame times.
pub const ACTIVE_RATE: usize = 10;

/// How often the recent numbers are worked out again while frames arrive.
const SUMMARY_PERIOD: Duration = Duration::from_millis(250);

/// The frames one output's window showed in the last [`GRAPH_SPAN`].
#[derive(Clone, Debug)]
pub struct FrameHistory {
    start: Instant,
    last: Option<Instant>,
    samples: VecDeque<FrameSample>,
    /// The last summary of [`RECENT`] frames that arrived at [`ACTIVE_RATE`] or more, and when (from the start).
    active: Option<(FrameSummary, Duration)>,
    /// When the recent numbers were last worked out (from the start).
    summarised: Option<Duration>,
}

impl FrameHistory {
    /// An empty history whose times count from `start`.
    #[must_use]
    pub fn new(start: Instant) -> Self {
        Self {
            start,
            last: None,
            samples: VecDeque::new(),
            active: None,
            summarised: None,
        }
    }

    /// Records a frame shown at `now` that took `present` to put on screen, when the receiver had counted `received`
    /// frames; drops what is older than [`GRAPH_SPAN`] and past [`MAX_SAMPLES`], and works the recent numbers out again
    /// every [`SUMMARY_PERIOD`].
    pub fn record(&mut self, now: Instant, present: Duration, received: u64) {
        let interval_ms = self.last.map(|last| millis(now.saturating_duration_since(last)));
        self.last = Some(now);
        if self.samples.len() == MAX_SAMPLES {
            self.samples.pop_front();
        }
        let at = now.saturating_duration_since(self.start);
        self.samples.push_back(FrameSample {
            at,
            interval_ms,
            present_ms: millis(present),
            received,
        });
        self.trim(now);
        if self
            .summarised
            .is_none_or(|summarised| at.saturating_sub(summarised) >= SUMMARY_PERIOD)
        {
            self.summarised = Some(at);
            let since = at.saturating_sub(RECENT);
            let count = self.samples.iter().filter(|sample| sample.at >= since).count();
            if count >= ACTIVE_RATE * usize::try_from(RECENT.as_secs()).unwrap_or(1)
                && let Some(summary) = self.summary_since(since)
            {
                self.active = Some((summary, at));
            }
        }
    }

    /// New frames that arrived in the second before `now`.
    #[must_use]
    pub fn rate(&self, now: Instant) -> usize {
        let since = self.elapsed(now).saturating_sub(Duration::from_secs(1));
        self.samples.iter().filter(|sample| sample.at > since).count()
    }

    /// The numbers of the last [`RECENT`] frames that arrived at [`ACTIVE_RATE`] a second or more, and how long before
    /// `now` they were worked out; `None` before frames ever arrived that fast.
    #[must_use]
    pub fn recent(&self, now: Instant) -> Option<(FrameSummary, Duration)> {
        self.active
            .map(|(summary, at)| (summary, self.elapsed(now).saturating_sub(at)))
    }

    /// Drops the frames older than [`GRAPH_SPAN`] at `now`.
    pub fn trim(&mut self, now: Instant) {
        let since = now.saturating_duration_since(self.start).saturating_sub(GRAPH_SPAN);
        while self.samples.front().is_some_and(|sample| sample.at < since) {
            self.samples.pop_front();
        }
    }

    /// The frames kept, oldest first.
    #[must_use]
    pub fn samples(&self) -> &VecDeque<FrameSample> {
        &self.samples
    }

    /// The time from the history's start to `now`: where the graph's right edge is.
    #[must_use]
    pub fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.start)
    }

    /// What the kept frames come to; `None` before the second frame.
    #[must_use]
    pub fn summary(&self) -> Option<FrameSummary> {
        self.summary_since(Duration::ZERO)
    }

    /// What the frames kept from `since` (from the start) come to; `None` for fewer than two.
    fn summary_since(&self, since: Duration) -> Option<FrameSummary> {
        let samples: Vec<&FrameSample> = self.samples.iter().filter(|sample| sample.at >= since).collect();
        let first = samples.first()?;
        let last = samples.last()?;
        let frames = samples.len();
        if frames < 2 {
            return None;
        }
        let span = last.at.saturating_sub(first.at).as_secs_f64();
        let fps = if span > 0.0 { count_f64(frames - 1) / span } else { 0.0 };
        // The first kept frame's interval reaches back before the span; it is left out with the frame before it.
        let intervals: Vec<f32> = samples.iter().skip(1).filter_map(|sample| sample.interval_ms).collect();
        let presents: Vec<f32> = samples.iter().map(|sample| sample.present_ms).collect();
        let arrived = last.received.saturating_sub(first.received);
        Some(FrameSummary {
            frames,
            fps,
            interval: Spread::of(&intervals),
            present: Spread::of(&presents),
            skipped: arrived.saturating_sub(u64::try_from(frames - 1).unwrap_or(u64::MAX)),
        })
    }
}

/// The CPU time a process used, in clock ticks ([`USER_HZ`]), from its `/proc/PID/stat`: user and system time, the
/// 14th and 15th fields. `None` when the text is not a `stat` line.
#[must_use]
pub fn process_ticks(stat: &str) -> Option<u64> {
    // `pid (comm) state …`: the name may hold spaces and parentheses, so the fields are counted from the last `)`, where
    // the third field (state) is the first.
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some(user + system)
}

/// The CPU time of process `pid` from `proc` (`/proc`, or a tree shaped like it), in clock ticks.
#[must_use]
pub fn read_ticks(proc: &Path, pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(proc.join(pid.to_string()).join("stat")).ok()?;
    process_ticks(&stat)
}

/// A share of one core between two readings of a CPU time.
#[derive(Clone, Copy, Debug, Default)]
pub struct CpuMeter {
    last: Option<(Instant, u64)>,
}

impl CpuMeter {
    /// Takes the reading `ticks` at `now`: answers the share of one core, in percent, used since the last reading;
    /// `None` for the first reading, or when the time did not move.
    pub fn sample(&mut self, now: Instant, ticks: u64) -> Option<f64> {
        let last = self.last.replace((now, ticks))?;
        let seconds = now.saturating_duration_since(last.0).as_secs_f64();
        if seconds <= 0.0 {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let used = ticks.saturating_sub(last.1) as f64 / USER_HZ as f64;
        Some(used / seconds * 100.0)
    }

    /// Forgets the last reading: the next process measured is another one.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// A share of one core used by a set of processes that changes (a session's processes come and go): only the
/// processes read both times count, so one that starts does not add its whole life's CPU time at once, and one that
/// ends takes nothing away.
#[derive(Clone, Debug, Default)]
pub struct TreeMeter {
    last: Option<(Instant, BTreeMap<u32, u64>)>,
}

impl TreeMeter {
    /// Takes `readings` (each process and its CPU time in ticks) at `now`: answers the share of one core, in percent,
    /// the processes read both times used since the last reading; `None` for the first, or when the time did not move.
    pub fn sample(&mut self, now: Instant, readings: &[(u32, u64)]) -> Option<f64> {
        let current: BTreeMap<u32, u64> = readings.iter().copied().collect();
        let (then, before) = self.last.replace((now, current))?;
        let seconds = now.saturating_duration_since(then).as_secs_f64();
        if seconds <= 0.0 {
            return None;
        }
        let (_, current) = self.last.as_ref()?;
        let ticks: u64 = current
            .iter()
            .filter_map(|(pid, ticks)| before.get(pid).map(|old| ticks.saturating_sub(*old)))
            .sum();
        #[allow(clippy::cast_precision_loss)]
        let used = ticks as f64 / USER_HZ as f64;
        Some(used / seconds * 100.0)
    }

    /// Forgets the last reading.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// The session's compositor among `processes` (in `proc`): the one started with `--role compositor`.
#[must_use]
pub fn compositor_among(proc: &Path, processes: &[u32]) -> Option<u32> {
    processes.iter().copied().find(|pid| {
        let Ok(arguments) = std::fs::read(proc.join(pid.to_string()).join("cmdline")) else {
            return false;
        };
        let mut arguments = arguments.split(|byte| *byte == 0);
        while let Some(argument) = arguments.next() {
            if argument == b"--role" {
                return arguments.next() == Some(b"compositor".as_slice());
            }
            if argument == b"--role=compositor" {
                return true;
            }
        }
        false
    })
}

/// The corner of an output the stats overlay is pinned to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    /// Every corner, in the menu's order.
    pub const ALL: [Self; 4] = [Self::TopLeft, Self::TopRight, Self::BottomLeft, Self::BottomRight];

    /// The corner's name in the state file.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|corner| corner.key() == key)
    }
}

/// How much the stats overlay shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Detail {
    /// One line: the frame rate, the frame time and its 95th percentile.
    Compact,
    /// The frame rate, a frame-time graph and the rest, a short line each.
    #[default]
    Full,
}

impl Detail {
    /// The detail's name in the state file.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Full => "full",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Self::Compact, Self::Full]
            .into_iter()
            .find(|detail| detail.key() == key)
    }
}

/// How the stats overlay was left: whether it is shown, its corner and its detail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelState {
    pub open: bool,
    pub corner: Corner,
    pub detail: Detail,
}

impl PanelState {
    /// The file the state is kept in: `gnoblin/devkit-panel` under `$XDG_STATE_HOME` (or `~/.local/state`).
    #[must_use]
    pub fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
        Some(base.join("gnoblin").join("devkit-panel"))
    }

    /// The state in `text` (`open true|false`, `corner top-left|…` and `detail compact|full` lines); what it does not
    /// say, or says in words it does not know (an older file's `rect` line), is the default.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut state = Self::default();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            match (words.next(), words.next()) {
                (Some("open"), value) => state.open = value == Some("true"),
                (Some("corner"), Some(value)) => state.corner = Corner::from_key(value).unwrap_or_default(),
                (Some("detail"), Some(value)) => state.detail = Detail::from_key(value).unwrap_or_default(),
                _ => {}
            }
        }
        state
    }

    /// The state as [`Self::parse`] reads it.
    #[must_use]
    pub fn format(&self) -> String {
        format!(
            "open {}\ncorner {}\ndetail {}\n",
            self.open,
            self.corner.key(),
            self.detail.key()
        )
    }

    /// The state in `path`; the default when it cannot be read.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).map_or_else(|_| Self::default(), |text| Self::parse(&text))
    }

    /// Writes the state to `path`, making its directory.
    ///
    /// # Errors
    ///
    /// The error of making the directory or writing the file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        std::fs::write(path, self.format())
    }
}

/// The stats overlay's state and the file it is kept in: a change is written once, when it differs from what the
/// file has.
#[derive(Clone, Debug)]
pub struct PanelMemory {
    path: Option<PathBuf>,
    state: PanelState,
    written: PanelState,
}

impl PanelMemory {
    /// The state kept in `path` ([`PanelState::path`] in the devkit); with no path, the default, kept nowhere.
    #[must_use]
    pub fn load(path: Option<PathBuf>) -> Self {
        let state = path.as_deref().map(PanelState::load).unwrap_or_default();
        Self {
            path,
            state,
            written: state,
        }
    }

    #[must_use]
    pub fn state(&self) -> PanelState {
        self.state
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state.open
    }

    /// Shows a hidden overlay and hides a shown one; answers whether it is shown now.
    pub fn toggle(&mut self) -> bool {
        self.state.open = !self.state.open;
        self.state.open
    }

    pub fn set_corner(&mut self, corner: Corner) {
        self.state.corner = corner;
    }

    pub fn set_detail(&mut self, detail: Detail) {
        self.state.detail = detail;
    }

    /// Writes the state when it differs from what was written last; answers why it could not be written.
    ///
    /// # Errors
    ///
    /// The error of writing the file, once per state that differs (the next call does not try that state again).
    pub fn save(&mut self) -> Result<(), String> {
        if self.state == self.written {
            return Ok(());
        }
        self.written = self.state;
        let Some(path) = &self.path else {
            return Ok(());
        };
        self.state.save(path).map_err(|error| {
            format!(
                "the stats overlay's state could not be kept in {}: {error}",
                path.display()
            )
        })
    }
}

/// The compositor's own frame timing for an output over the last period it published, from the IPC's `output` object
/// (`frame_*`): what the session measured, not the devkit.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompositorFrames {
    /// The mean and the longest time the compositor took to draw a frame, in milliseconds.
    pub draw_ms: f64,
    pub draw_max_ms: f64,
    /// The mean and the longest time between two frames drawn back to back, in milliseconds; 0 when the period had none.
    pub interval_ms: f64,
    pub interval_max_ms: f64,
    /// The frames shown a refresh late, and the frames presented, since the output appeared.
    pub missed: u64,
    pub presented: u64,
}

/// What draws an output, as the session reports it (`renderer_*` of the IPC's `output` object): the driver's own words.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RendererReport {
    /// `gles`, `vulkan` or `software`.
    pub kind: String,
    /// The graphics API version, such as `3.2` or `1.4.311`; empty for software.
    pub api_version: String,
    /// The device as the driver names it; empty for software.
    pub device: String,
    /// The driver's name for itself, such as `radeonsi`, `radv` or `pixman`.
    pub driver: String,
    /// What the driver says of its version, such as `Mesa 25.1.3`.
    pub driver_info: String,
}

impl RendererReport {
    /// The API by name and version, then the device as the driver names it: `OpenGL ES 3.2 · AMD Radeon RX 9060 XT
    /// (radeonsi, gfx1200, …)`, `Vulkan 1.4.311 · llvmpipe (LLVM 19.1.7, 256 bits)`, or `software` alone. A part the
    /// session did not report is left out.
    #[must_use]
    pub fn api_line(&self) -> String {
        let api = match self.kind.as_str() {
            "gles" => "OpenGL ES",
            "vulkan" => "Vulkan",
            other => other,
        };
        let mut line = api.to_owned();
        if !self.api_version.is_empty() {
            line.push(' ');
            line.push_str(&self.api_version);
        }
        if !self.device.is_empty() {
            line.push_str(" · ");
            line.push_str(&self.device);
        }
        line
    }

    /// The driver's name and what it says of its version, `radeonsi  Mesa 25.1.3`; `None` when it reported neither.
    #[must_use]
    pub fn driver_line(&self) -> Option<String> {
        match (self.driver.is_empty(), self.driver_info.is_empty()) {
            (true, true) => None,
            (false, true) => Some(self.driver.clone()),
            (true, false) => Some(self.driver_info.clone()),
            (false, false) => Some(format!("{}  {}", self.driver, self.driver_info)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_keeps_ten_seconds_of_frames_and_no_more_than_its_cap() {
        let start = Instant::now();
        let mut history = FrameHistory::new(start);
        // 20 s at 60 frames a second: only the last 10 s stay.
        for frame in 0..1200_u32 {
            let at = start + Duration::from_micros(u64::from(frame) * 16_667);
            history.record(at, Duration::from_millis(2), u64::from(frame) + 1);
        }
        let samples = history.samples();
        let span = samples.back().unwrap().at - samples.front().unwrap().at;
        assert!(span <= GRAPH_SPAN, "{span:?}");
        assert!((599..=601).contains(&samples.len()), "{}", samples.len());
        assert!(
            samples
                .iter()
                .all(|sample| sample.at + GRAPH_SPAN >= samples.back().unwrap().at)
        );

        // A flood within the span stops at the cap, oldest dropped first.
        let mut flood = FrameHistory::new(start);
        for frame in 0..(u64::try_from(MAX_SAMPLES).unwrap() + 100) {
            flood.record(start + Duration::from_micros(frame * 100), Duration::ZERO, frame);
        }
        assert_eq!(flood.samples().len(), MAX_SAMPLES);
        assert_eq!(flood.samples().front().unwrap().received, 100);

        // Nothing new for longer than the span: trimming empties it.
        let quiet = start + Duration::from_secs(40);
        history.trim(quiet);
        assert!(history.samples().is_empty());
        assert_eq!(history.summary(), None);
    }

    #[test]
    fn the_summary_has_the_rate_the_spreads_and_the_frames_never_shown() {
        let start = Instant::now();
        let mut history = FrameHistory::new(start);
        assert_eq!(history.summary(), None, "no frame");
        // 31 frames 20 ms apart, one gap of 100 ms in the middle; each took 1 ms, one 9 ms. The receiver counts two
        // frames for each shown one from the 11th on: ten replaced before they were shown.
        let mut at = start;
        let mut received = 0;
        for frame in 0..31_u32 {
            at += if frame == 15 {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(20)
            };
            received += if frame > 10 && frame <= 20 { 2 } else { 1 };
            let cost = if frame == 7 { 9 } else { 1 };
            history.record(at, Duration::from_millis(cost), received);
        }
        let summary = history.summary().unwrap();
        assert_eq!(summary.frames, 31);
        // 30 intervals over 29 × 20 + 100 = 680 ms.
        assert!((summary.fps - 30.0 / 0.68).abs() < 0.01, "{}", summary.fps);
        assert!(
            (summary.interval.mean - 680.0 / 30.0).abs() < 0.01,
            "{:?}",
            summary.interval
        );
        assert!((summary.interval.max - 100.0).abs() < 0.01);
        // 95 % of 30 is 28.5: the 29th smallest, still 20 ms; the gap is the 30th.
        assert!((summary.interval.p95 - 20.0).abs() < 0.01, "{:?}", summary.interval);
        assert!((summary.present.max - 9.0).abs() < 0.01);
        assert!(
            (summary.present.mean - 39.0 / 31.0).abs() < 0.01,
            "{:?}",
            summary.present
        );
        assert_eq!(summary.skipped, 10);
    }

    #[test]
    fn spreads_of_few_values() {
        assert_eq!(Spread::of(&[]), Spread::default());
        let one = Spread::of(&[4.0]);
        assert_eq!((one.mean, one.p95, one.max), (4.0, 4.0, 4.0));
        let twenty: Vec<f32> = (1..=20_u8).map(f32::from).collect();
        let spread = Spread::of(&twenty);
        assert_eq!(spread.p95, 19.0, "the 19th of 20");
        assert_eq!(spread.max, 20.0);
        assert!((spread.mean - 10.5).abs() < 1e-9);
    }

    #[test]
    fn cpu_is_read_from_stat_and_turned_into_a_share_of_a_core() {
        // A name with spaces and a parenthesis, as `gnoblin (compositor)` has: fields 14 and 15 are 250 and 50.
        let stat = "4242 (gnoblin (compositor)) S 1 4242 4242 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 9 0 100 0 0";
        assert_eq!(process_ticks(stat), Some(300));
        assert_eq!(process_ticks("garbage"), None);
        assert_eq!(process_ticks("1 (x) S 1"), None, "too short");

        let start = Instant::now();
        let mut meter = CpuMeter::default();
        assert_eq!(
            meter.sample(start, 300),
            None,
            "the first reading has nothing to compare with"
        );
        // 50 ticks (0.5 s of CPU) in 2 s: a quarter of a core.
        let share = meter.sample(start + Duration::from_secs(2), 350).unwrap();
        assert!((share - 25.0).abs() < 1e-9, "{share}");
        assert_eq!(
            meter.sample(start + Duration::from_secs(2), 400),
            None,
            "no time passed"
        );
        meter.reset();
        assert_eq!(meter.sample(start + Duration::from_secs(3), 0), None);
    }

    #[test]
    fn the_compositor_is_the_process_with_the_compositor_role() {
        let proc = tempfile::tempdir().expect("a temporary directory");
        let write = |pid: u32, arguments: &[&str]| {
            let directory = proc.path().join(pid.to_string());
            std::fs::create_dir_all(&directory).expect("a process directory");
            let mut cmdline = arguments.join("\0");
            cmdline.push('\0');
            std::fs::write(directory.join("cmdline"), cmdline).expect("cmdline");
        };
        write(11, &["/opt/gnoblin/bin/gnoblin", "--role", "services"]);
        write(
            12,
            &[
                "/opt/gnoblin/bin/gnoblin",
                "--role",
                "compositor",
                "--backend",
                "headless",
            ],
        );
        write(13, &["foot", "--role", "compositor-ish"]);
        assert_eq!(compositor_among(proc.path(), &[11, 13, 12]), Some(12));
        assert_eq!(compositor_among(proc.path(), &[11, 13]), None);
        assert_eq!(compositor_among(proc.path(), &[99]), None, "a process gone");
    }

    #[test]
    fn the_panel_state_round_trips_and_unknown_lines_are_ignored() {
        let state = PanelState {
            open: true,
            corner: Corner::BottomRight,
            detail: Detail::Compact,
        };
        assert_eq!(PanelState::parse(&state.format()), state);
        assert_eq!(PanelState::parse(""), PanelState::default());
        assert_eq!(PanelState::default().corner, Corner::TopLeft);
        assert_eq!(PanelState::default().detail, Detail::Full);
        assert_eq!(
            PanelState::parse("open true\nrect 1 2 300 400\ncorner sideways\nnoise\n"),
            PanelState {
                open: true,
                ..PanelState::default()
            },
            "an older file's rectangle and an unknown corner are the default"
        );
        for corner in Corner::ALL {
            assert_eq!(Corner::from_key(corner.key()), Some(corner));
        }

        let home = tempfile::tempdir().expect("a temporary directory");
        let path = home.path().join("gnoblin").join("devkit-panel");
        assert_eq!(PanelState::load(&path), PanelState::default(), "no file yet");
        state.save(&path).expect("saved");
        assert_eq!(PanelState::load(&path), state);
    }

    #[test]
    fn a_tree_meter_counts_only_the_processes_read_both_times() {
        let start = Instant::now();
        let mut meter = TreeMeter::default();
        assert_eq!(meter.sample(start, &[(10, 1000), (11, 50)]), None);
        // 10 used 100 ticks, 11 ended, 12 started with a long life behind it: a second of CPU over 2 s, 50 %.
        let share = meter
            .sample(start + Duration::from_secs(2), &[(10, 1100), (12, 90_000)])
            .unwrap();
        assert!((share - 50.0).abs() < 1e-9, "{share}");
        // 12 counts from now on.
        let share = meter
            .sample(start + Duration::from_secs(3), &[(10, 1100), (12, 90_050)])
            .unwrap();
        assert!((share - 50.0).abs() < 1e-9, "{share}");
        meter.reset();
        assert_eq!(meter.sample(start + Duration::from_secs(4), &[]), None);
    }

    #[test]
    fn the_overlay_toggles_and_is_written_once_its_state_changed() {
        let home = tempfile::tempdir().expect("a temporary directory");
        let path = home.path().join("state").join("gnoblin").join("devkit-panel");
        let mut memory = PanelMemory::load(Some(path.clone()));
        assert!(!memory.is_open(), "hidden the first time");
        memory.save().expect("nothing to write");
        assert!(!path.exists(), "an unchanged state is not written");

        assert!(memory.toggle());
        memory.set_corner(Corner::TopRight);
        memory.set_detail(Detail::Compact);
        memory.save().expect("written");
        let kept = PanelMemory::load(Some(path.clone())).state();
        assert_eq!(
            kept,
            PanelState {
                open: true,
                corner: Corner::TopRight,
                detail: Detail::Compact
            },
            "the next run shows it the same way"
        );
        assert!(!memory.toggle());
        memory.save().expect("written");
        assert!(!PanelMemory::load(Some(path)).is_open());

        let mut nowhere = PanelMemory::load(None);
        assert!(nowhere.toggle());
        nowhere.save().expect("kept nowhere, no error");
    }

    #[test]
    fn frame_times_are_worked_out_only_while_frames_come_fast_and_kept_with_their_age() {
        let start = Instant::now();
        let mut history = FrameHistory::new(start);
        // A session that draws now and then: a frame every 300 ms for 3 s. Never 10 a second: no frame times.
        for frame in 1..=10_u64 {
            history.record(
                start + Duration::from_millis(frame * 300),
                Duration::from_millis(1),
                frame,
            );
        }
        let quiet = start + Duration::from_millis(3000);
        assert_eq!(
            history.recent(quiet),
            None,
            "the gaps between pictures are not frame times"
        );
        assert_eq!(
            history.rate(quiet),
            4,
            "four new frames in the last second (2.1, 2.4, 2.7 and 3 s)"
        );

        // Then 2 s at 50 frames a second: frame times of 20 ms.
        let busy_start = start + Duration::from_millis(3000);
        for frame in 1..=100_u64 {
            history.record(
                busy_start + Duration::from_millis(frame * 20),
                Duration::from_millis(2),
                10 + frame,
            );
        }
        let busy_end = busy_start + Duration::from_millis(2000);
        let (summary, age) = history.recent(busy_end).expect("frames came fast");
        assert!(age < Duration::from_millis(300), "{age:?}");
        assert!((summary.interval.mean - 20.0).abs() < 0.5, "{:?}", summary.interval);
        assert!(
            summary.interval.max < 25.0,
            "the 300 ms gaps before are outside the recent span: {:?}",
            summary.interval
        );
        assert_eq!(history.rate(busy_end), 50);

        // Then nothing for 5 s: the busy numbers stay, five seconds older; no new frames a second.
        let later = busy_end + Duration::from_secs(5);
        let (kept, age) = history.recent(later).expect("the last busy numbers are kept");
        assert_eq!(kept, summary);
        assert!(age >= Duration::from_secs(5), "{age:?}");
        assert_eq!(history.rate(later), 0);
    }

    #[test]
    fn a_renderer_reads_as_its_api_and_device_then_its_driver() {
        let gles = RendererReport {
            kind: "gles".to_owned(),
            api_version: "3.2".to_owned(),
            device: "AMD Radeon RX 9060 XT (radeonsi, gfx1200)".to_owned(),
            driver: "radeonsi".to_owned(),
            driver_info: "Mesa 25.1.3".to_owned(),
        };
        assert_eq!(
            gles.api_line(),
            "OpenGL ES 3.2 · AMD Radeon RX 9060 XT (radeonsi, gfx1200)"
        );
        assert_eq!(gles.driver_line().as_deref(), Some("radeonsi  Mesa 25.1.3"));
        let vulkan = RendererReport {
            kind: "vulkan".to_owned(),
            api_version: "1.4.311".to_owned(),
            device: "llvmpipe (LLVM 19.1.7, 256 bits)".to_owned(),
            driver: "llvmpipe".to_owned(),
            driver_info: String::new(),
        };
        assert_eq!(vulkan.api_line(), "Vulkan 1.4.311 · llvmpipe (LLVM 19.1.7, 256 bits)");
        assert_eq!(
            vulkan.driver_line().as_deref(),
            Some("llvmpipe"),
            "no version said, none shown"
        );
        let software = RendererReport {
            kind: "software".to_owned(),
            driver: "pixman".to_owned(),
            ..RendererReport::default()
        };
        assert_eq!(software.api_line(), "software", "no API and no device to show");
        assert_eq!(software.driver_line().as_deref(), Some("pixman"));
        assert_eq!(RendererReport::default().driver_line(), None);
    }
}
