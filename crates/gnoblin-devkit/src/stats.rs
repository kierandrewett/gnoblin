//! The numbers of the devkit's stats overlay, without the overlay: each output's recent frames, what they cost the
//! window, the CPU and memory the devkit and the compositor use, and what the devkit keeps for its next run.
//!
//! - [`FrameHistory`] keeps the frames the window showed in the last [`GRAPH_SPAN`] (a ring buffer by time, at most
//!   [`MAX_SAMPLES`] long): when each arrived, the interval since the one before and how long the window took to put it
//!   on screen (an upload from memory, or a copy on the GPU), and the devkit link's count of frames that arrived, so
//!   the frames the window replaced before it showed them are known too. [`FrameHistory::summary`] works out the frame
//!   rate and the intervals' and costs' mean, 95th percentile and maximum.
//! - [`CpuMeter`] turns the CPU time `/proc/PID/stat` reports into a share of one core between two readings;
//!   [`read_rss_kib`] reads the memory a process holds from `/proc/PID/status`.
//! - [`DevkitState`] is whether the overlay is shown, whether *Grab input* is on and the overlay's [`Layout`] (which
//!   panels are shown, in which slot), kept in the devkit's state file between runs; [`Grab`] is what the grab came to.
//! - [`CompositorFrames`] and [`RendererReport`] are what the session itself reports of an output: its own frame timing
//!   and what draws it, from the IPC's `output` object.
//!
//! Everything here is plain data and arithmetic, so the tests drive it with made-up times.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::layout::{Layout, Panel, Slot};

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

/// The memory a process holds in RAM, in KiB, from its `/proc/PID/status` (`VmRSS:  123456 kB`). `None` without that
/// line (a kernel thread, or text that is not a `status` file).
#[must_use]
pub fn process_rss_kib(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse().ok())
}

/// The memory process `pid` from `proc` holds in RAM, in KiB.
#[must_use]
pub fn read_rss_kib(proc: &Path, pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(proc.join(pid.to_string()).join("status")).ok()?;
    process_rss_kib(&status)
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

/// Whether the desktop's shortcuts go to the session: *Grab input* is off, asked for and not kept by the desktop (it
/// has not granted the inhibitor, or took it back), or kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Grab {
    #[default]
    Off,
    Asked,
    Kept,
}

impl Grab {
    /// The grab `asked` for, which the desktop `kept` or not.
    #[must_use]
    pub const fn of(asked: bool, kept: bool) -> Self {
        match (asked, kept) {
            (false, _) => Self::Off,
            (true, false) => Self::Asked,
            (true, true) => Self::Kept,
        }
    }

    /// How the window title and the overlay say it: nothing while the grab is off.
    #[must_use]
    pub const fn label(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Asked => Some("Input grab refused"),
            Self::Kept => Some("Input grabbed"),
        }
    }
}

/// How the devkit was left, for its next run: whether the stats overlay is shown, whether *Grab input* is on and how the
/// overlay's panels are laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DevkitState {
    pub open: bool,
    pub grab: bool,
    pub layout: Layout,
}

impl DevkitState {
    /// The file the state is kept in: `gnoblin/devkit-state` under `$XDG_STATE_HOME` (or `~/.local/state`).
    #[must_use]
    pub fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
        Some(base.join("gnoblin").join("devkit-state"))
    }

    /// The state in `text` (`open true|false` and `grab true|false` lines, then a `panel NAME on|off SLOT` line for each
    /// panel of the layout); what it does not say, or says in words it does not know, is the default.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut state = Self {
            layout: Layout::parse(text),
            ..Self::default()
        };
        for line in text.lines() {
            let mut words = line.split_whitespace();
            match words.next() {
                Some("open") => state.open = words.next() == Some("true"),
                Some("grab") => state.grab = words.next() == Some("true"),
                _ => {}
            }
        }
        state
    }

    /// The state as [`Self::parse`] reads it.
    #[must_use]
    pub fn format(&self) -> String {
        format!("open {}\ngrab {}\n{}", self.open, self.grab, self.layout.format())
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

/// The devkit's kept state and the file it is kept in: a change is written once, when it differs from what the file
/// has.
#[derive(Clone, Debug)]
pub struct DevkitMemory {
    path: Option<PathBuf>,
    state: DevkitState,
    written: DevkitState,
}

impl DevkitMemory {
    /// The state kept in `path` ([`DevkitState::path`] in the devkit); with no path, the default, kept nowhere.
    #[must_use]
    pub fn load(path: Option<PathBuf>) -> Self {
        let state = path.as_deref().map(DevkitState::load).unwrap_or_default();
        Self {
            path,
            state,
            written: state,
        }
    }

    #[must_use]
    pub fn state(&self) -> DevkitState {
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

    #[must_use]
    pub fn grab(&self) -> bool {
        self.state.grab
    }

    /// Keeps *Grab input* on or off for the next run.
    pub fn set_grab(&mut self, grab: bool) {
        self.state.grab = grab;
    }

    /// The overlay's layout.
    #[must_use]
    pub fn layout(&self) -> &Layout {
        &self.state.layout
    }

    /// Shows or hides `panel`, for this run and the next.
    pub fn set_panel(&mut self, panel: Panel, on: bool) {
        self.state.layout.set_on(panel, on);
    }

    /// Moves `panel` to `slot`, for this run and the next.
    pub fn set_slot(&mut self, panel: Panel, slot: Slot) {
        self.state.layout.set_slot(panel, slot);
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
        self.state
            .save(path)
            .map_err(|error| format!("the devkit's state could not be kept in {}: {error}", path.display()))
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
    /// The renderer by name: `OpenGL ES`, `Vulkan`, or the kind the session reported (`software`) when it is neither.
    #[must_use]
    pub fn name(&self) -> &str {
        match self.kind.as_str() {
            "gles" => "OpenGL ES",
            "vulkan" => "Vulkan",
            other => other,
        }
    }

    /// The driver's name and what it says of its version, `radeonsi Mesa 25.1.3`; `None` when it reported neither.
    #[must_use]
    pub fn driver_line(&self) -> Option<String> {
        match (self.driver.is_empty(), self.driver_info.is_empty()) {
            (true, true) => None,
            (false, true) => Some(self.driver.clone()),
            (true, false) => Some(self.driver_info.clone()),
            (false, false) => Some(format!("{} {}", self.driver, self.driver_info)),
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
    fn memory_is_read_from_status() {
        let status = "Name:\tgnoblin\nVmPeak:\t  900000 kB\nVmRSS:\t  312456 kB\nThreads:\t9\n";
        assert_eq!(process_rss_kib(status), Some(312_456));
        assert_eq!(
            process_rss_kib("Name:\tkthreadd\nThreads:\t1\n"),
            None,
            "a kernel thread has none"
        );
        let proc = tempfile::tempdir().expect("a temporary directory");
        std::fs::create_dir_all(proc.path().join("42")).expect("made");
        std::fs::write(proc.path().join("42/status"), status).expect("written");
        assert_eq!(read_rss_kib(proc.path(), 42), Some(312_456));
        assert_eq!(read_rss_kib(proc.path(), 43), None, "a process gone");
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
    fn the_devkit_state_round_trips_and_unknown_lines_are_ignored() {
        let state = DevkitState {
            open: true,
            grab: true,
            layout: Layout::default(),
        };
        assert_eq!(DevkitState::parse(&state.format()), state);
        assert_eq!(DevkitState::parse(""), DevkitState::default());
        assert_eq!(
            DevkitState::default(),
            DevkitState {
                open: false,
                grab: false,
                layout: Layout::default(),
            }
        );
        assert_eq!(
            DevkitState::parse("open true\nrect 1 2 300 400\ngrab true\nnoise\n"),
            state,
            "a line it does not know is ignored"
        );

        let home = tempfile::tempdir().expect("a temporary directory");
        let path = home.path().join("gnoblin").join("devkit-state");
        assert_eq!(DevkitState::load(&path), DevkitState::default(), "no file yet");
        state.save(&path).expect("saved");
        assert_eq!(DevkitState::load(&path), state);
    }

    #[test]
    fn the_layout_is_kept_beside_the_overlay_and_an_older_file_has_the_default() {
        let mut layout = Layout::default();
        layout.set_on(Panel::Plugins, false);
        layout.set_on(Panel::LogTail, true);
        layout.set_slot(Panel::LogTail, Slot::BottomRight);
        let state = DevkitState {
            open: true,
            grab: false,
            layout,
        };
        let text = state.format();
        assert!(
            text.starts_with("open true\ngrab false\npanel session on top-left\n"),
            "{text}"
        );
        assert_eq!(DevkitState::parse(&text), state);
        let older = DevkitState::parse("open true\ngrab true\n");
        assert_eq!(
            older.layout,
            Layout::default(),
            "a file from before the layout has today's"
        );
        assert!(older.open && older.grab, "and its other lines still count");

        let home = tempfile::tempdir().expect("a temporary directory");
        let path = home.path().join("state").join("gnoblin").join("devkit-state");
        let mut memory = DevkitMemory::load(Some(path.clone()));
        memory.set_panel(Panel::LogTail, true);
        memory.set_slot(Panel::LogTail, Slot::BottomRight);
        memory.set_panel(Panel::Plugins, false);
        memory.save().expect("written");
        let next = DevkitMemory::load(Some(path));
        assert!(next.layout().is_on(Panel::LogTail), "a switch is kept for the next run");
        assert_eq!(next.layout().slot(Panel::LogTail), Slot::BottomRight);
        assert!(!next.layout().is_on(Panel::Plugins));
        assert!(!next.is_open(), "beside the overlay's own switch, which did not change");
    }

    #[test]
    fn the_grab_says_whether_the_desktop_kept_what_was_asked() {
        assert_eq!(Grab::of(false, false), Grab::Off);
        assert_eq!(
            Grab::of(false, true),
            Grab::Off,
            "an inhibitor kept after the switch went off is not a grab"
        );
        assert_eq!(Grab::of(true, false), Grab::Asked);
        assert_eq!(Grab::of(true, true), Grab::Kept);
        assert_eq!(
            [Grab::Off, Grab::Asked, Grab::Kept].map(Grab::label),
            [None, Some("Input grab refused"), Some("Input grabbed")]
        );
    }

    #[test]
    fn the_overlay_toggles_and_is_written_once_its_state_changed() {
        let home = tempfile::tempdir().expect("a temporary directory");
        let path = home.path().join("state").join("gnoblin").join("devkit-state");
        let mut memory = DevkitMemory::load(Some(path.clone()));
        assert!(!memory.is_open(), "hidden the first time");
        memory.save().expect("nothing to write");
        assert!(!path.exists(), "an unchanged state is not written");

        assert!(memory.toggle());
        memory.save().expect("written");
        let kept = DevkitMemory::load(Some(path.clone())).state();
        assert_eq!(
            kept,
            DevkitState {
                open: true,
                grab: false,
                layout: Layout::default(),
            },
            "the next run shows it the same way"
        );
        assert!(!memory.toggle());
        memory.save().expect("written");
        assert!(!DevkitMemory::load(Some(path.clone())).is_open());

        // The grab is kept beside it, and the overlay's line stays as it was.
        memory.set_grab(true);
        memory.save().expect("written");
        let next = DevkitMemory::load(Some(path));
        assert!(next.grab(), "the next run asks for the grab again");
        assert!(!next.is_open());

        let mut nowhere = DevkitMemory::load(None);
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
    fn a_renderer_reads_as_its_name() {
        let named = |kind: &str| {
            RendererReport {
                kind: kind.to_owned(),
                ..RendererReport::default()
            }
            .name()
            .to_owned()
        };
        assert_eq!(named("gles"), "OpenGL ES");
        assert_eq!(named("vulkan"), "Vulkan");
        assert_eq!(named("software"), "software");
        assert_eq!(
            named("metal"),
            "metal",
            "a kind it does not know reads as the session said it"
        );
        let driver = |driver: &str, info: &str| {
            RendererReport {
                driver: driver.to_owned(),
                driver_info: info.to_owned(),
                ..RendererReport::default()
            }
            .driver_line()
        };
        assert_eq!(
            driver("radeonsi", "Mesa 25.1.3").as_deref(),
            Some("radeonsi Mesa 25.1.3")
        );
        assert_eq!(
            driver("llvmpipe", "").as_deref(),
            Some("llvmpipe"),
            "no version said, none shown"
        );
        assert_eq!(driver("", ""), None);
    }
}
