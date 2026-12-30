//! The figures the stats overlay's newer panels show, read from the session's IPC objects and from the host, without the
//! overlay: plain data and parsing, so the tests drive them with made-up values.
//!
//! - [`PluginHost`] and [`Seat`]: the `plugin_host` and `seat` objects, the plugin thread's turns and the pointer and
//!   keyboard.
//! - [`GpuMemory`]: an output's `gpu_memory_*` properties, the compositor's GPU memory against its budget.
//! - [`FocusedWindow`] and [`SessionCounts`]: the focused `window` object and the `session` object's counts.
//! - [`HostGpu`]: the busy share, video memory and temperature a GPU driver publishes under `/sys` (each only where the
//!   driver has the file), and [`gpu_device`], which finds the device the compositor draws on.
//! - [`LeakFigures`]: what `/proc/PID` says of a process that grows when it leaks: open files and threads; and the
//!   retired plugin libraries the plugin host keeps mapped, from the plugin rows' status text.
//! - [`log_tail`]: the last warnings and errors among the session's log lines.

use std::path::{Path, PathBuf};

use gnoblin_client::wire::PluginRow;

/// The compositor's GPU memory on an output, in bytes, from the `output` object's `gpu_memory_*` properties. The budget
/// figures are the whole session's, the same on every output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuMemory {
    /// The output-sized target and the copy a supersampled output averages down into.
    pub target: u64,
    /// The effect scratch targets.
    pub scratch: u64,
    /// The host-visible buffers a renderer keeps between frames.
    pub staging: u64,
    /// The pictures of the views drawn on the GPU.
    pub views: u64,
    /// The last presented frame the capture protocols copy from.
    pub capture: u64,
    /// The sum of the five before.
    pub total: u64,
    /// Every client's live buffers.
    pub clients: u64,
    /// The budget the compositor holds the clients, the renderers and capture to; 0 when it is off.
    pub budget: u64,
    /// The requests refused for passing a bound since the session began.
    pub refused: u64,
    /// The bytes given back from caches to make room for a client's buffer.
    pub evicted: u64,
}

impl GpuMemory {
    /// Whether the session reported any memory: an output that was not measured (or a session that does not publish the
    /// figures) has all zeros, which says nothing.
    #[must_use]
    pub fn is_known(&self) -> bool {
        self.total > 0 || self.clients > 0 || self.budget > 0
    }

    /// The memory the budget counts: the compositor's own and the clients'.
    #[must_use]
    pub fn used(&self) -> u64 {
        self.total.saturating_add(self.clients)
    }
}

/// The focused window, from its `window` object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FocusedWindow {
    pub app_id: String,
    pub title: String,
    /// Its size in logical pixels.
    pub width: u32,
    pub height: u32,
    /// Its buffer scale, when the session says.
    pub scale: Option<f64>,
    /// Whether it is an X11 window (through Xwayland) rather than a Wayland one, when the session says.
    pub xwayland: Option<bool>,
    /// How many times a second it committed a new picture over the last second, when the session says.
    pub commit_rate: Option<f64>,
    /// Whether it stopped answering the compositor's pings.
    pub unresponsive: bool,
}

/// What the session counts of itself, each when it says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionCounts {
    pub windows: Option<u64>,
    pub clients: Option<u64>,
    pub layer_surfaces: Option<u64>,
    pub popups: Option<u64>,
}

impl SessionCounts {
    /// Whether the session said any of them.
    #[must_use]
    pub fn is_known(&self) -> bool {
        self.windows.is_some() || self.clients.is_some() || self.layer_surfaces.is_some() || self.popups.is_some()
    }
}

/// The host GPU's figures: each is `None` where the driver publishes no such file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostGpu {
    /// The share of time the GPU was busy, in percent (`gpu_busy_percent`).
    pub busy_percent: Option<u32>,
    /// Video memory in use, in bytes (`mem_info_vram_used`).
    pub vram_used: Option<u64>,
    /// Video memory the device has, in bytes (`mem_info_vram_total`).
    pub vram_total: Option<u64>,
    /// The first temperature sensor, in degrees Celsius (`hwmon/hwmon*/temp1_input`).
    pub temperature: Option<f64>,
}

impl HostGpu {
    /// Whether the driver gave any figure.
    #[must_use]
    pub fn is_known(&self) -> bool {
        self.busy_percent.is_some()
            || self.vram_used.is_some()
            || self.vram_total.is_some()
            || self.temperature.is_some()
    }
}

/// The plugin thread, from the `plugin_host` object. Every plugin shares the thread, so one long turn stalls all of
/// them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginHost {
    /// The longest turn in the last second, in milliseconds; a turn still running counts. 0 when the thread was idle.
    pub turn_max_ms: f64,
    /// The plugin that took it; empty when none did.
    pub turn_max_plugin: String,
    /// Each plugin's budget strikes inside the strike window, in load order, the plugins with none included.
    pub strikes: Vec<(String, u64)>,
}

impl PluginHost {
    /// The strikes of `entries` (`name:count`, as the object publishes them); an entry that is not that is left out.
    #[must_use]
    pub fn strikes_of<'a>(entries: impl IntoIterator<Item = &'a str>) -> Vec<(String, u64)> {
        entries
            .into_iter()
            .filter_map(|entry| {
                let (name, count) = entry.rsplit_once(':')?;
                Some((name.to_owned(), count.parse().ok()?))
            })
            .collect()
    }
}

/// The seat's pointer and keyboard, from the `seat` object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seat {
    /// The connector of the output the pointer is on; empty when it is on none.
    pub pointer_output: String,
    /// The pointer's place from that output's top left corner, in logical pixels.
    pub pointer_x: f64,
    pub pointer_y: f64,
    /// What is under the pointer: `window`, `layer`, `popup`, `plugin` or `none`.
    pub pointer_surface: String,
    /// What owns it: `plugin`, `client` or `none`, and its name (a plugin's name, a client's application id or process
    /// name); the name is empty when there is none.
    pub pointer_owner_kind: String,
    pub pointer_owner: String,
    /// The active keyboard layout as xkb names it (`us`, `gb+dvorak`); empty when there is none.
    pub keyboard_layout: String,
    /// The modifiers held or locked: `shift`, `ctrl`, `alt`, `super`, `altgr`, `caps-lock`, `num-lock`.
    pub modifiers: Vec<String>,
}

impl Seat {
    /// Whether the session said anything of the pointer or the keyboard.
    #[must_use]
    pub fn is_known(&self) -> bool {
        !self.pointer_output.is_empty() || !self.keyboard_layout.is_empty() || !self.modifiers.is_empty()
    }
}

fn read_number<T: std::str::FromStr>(path: &Path) -> Option<T> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The figures of the GPU whose sysfs device directory is `device` (`/sys/class/drm/card0/device`); `None` when the
/// driver publishes none of them.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn read_host_gpu(device: &Path) -> Option<HostGpu> {
    let temperature = std::fs::read_dir(device.join("hwmon")).ok().and_then(|hwmons| {
        let mut sensors: Vec<PathBuf> = hwmons.flatten().map(|entry| entry.path().join("temp1_input")).collect();
        sensors.sort();
        // Millidegrees Celsius.
        sensors
            .iter()
            .find_map(|sensor| read_number::<i64>(sensor))
            .map(|milli| milli as f64 / 1000.0)
    });
    let gpu = HostGpu {
        busy_percent: read_number(&device.join("gpu_busy_percent")),
        vram_used: read_number(&device.join("mem_info_vram_used")),
        vram_total: read_number(&device.join("mem_info_vram_total")),
        temperature,
    };
    gpu.is_known().then_some(gpu)
}

/// The sysfs device directory of the GPU to read: the one the process `pid` (the compositor) has a DRM node of open
/// (`/dev/dri/renderD128` is `sys/class/drm/renderD128/device`), else the first `card*` with a busy share, else the
/// first with video memory figures. `proc` and `sys` are `/proc` and `/sys`, or trees shaped like them.
#[must_use]
pub fn gpu_device(proc: &Path, sys: &Path, pid: Option<u32>) -> Option<PathBuf> {
    let drm = sys.join("class/drm");
    if let Some(pid) = pid
        && let Ok(fds) = std::fs::read_dir(proc.join(pid.to_string()).join("fd"))
    {
        let mut nodes: Vec<String> = fds
            .flatten()
            .filter_map(|fd| std::fs::read_link(fd.path()).ok())
            .filter(|target| target.parent() == Some(Path::new("/dev/dri")))
            .filter_map(|target| target.file_name().and_then(|name| name.to_str()).map(str::to_owned))
            .collect();
        nodes.sort();
        nodes.dedup();
        for node in nodes {
            let device = drm.join(&node).join("device");
            if read_host_gpu(&device).is_some() {
                return Some(device);
            }
        }
    }
    let mut cards: Vec<PathBuf> = std::fs::read_dir(&drm)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("card")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .map(|entry| entry.path().join("device"))
        .collect();
    cards.sort();
    cards
        .iter()
        .find(|device| device.join("gpu_busy_percent").exists())
        .or_else(|| cards.iter().find(|device| device.join("mem_info_vram_used").exists()))
        .cloned()
}

/// What a process holds that grows when it leaks, besides its memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeakFigures {
    /// Open files (the entries of `/proc/PID/fd`).
    pub open_files: Option<u64>,
    /// Threads (`Threads:` of `/proc/PID/status`).
    pub threads: Option<u64>,
}

/// The threads a process has, from its `/proc/PID/status` text (`Threads:  31`).
#[must_use]
pub fn process_threads(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|count| count.parse().ok())
}

/// The open files and threads of process `pid` from `proc`.
#[must_use]
pub fn read_leak_figures(proc: &Path, pid: u32) -> LeakFigures {
    let directory = proc.join(pid.to_string());
    LeakFigures {
        open_files: std::fs::read_dir(directory.join("fd"))
            .ok()
            .map(|entries| u64::try_from(entries.flatten().count()).unwrap_or(u64::MAX)),
        threads: std::fs::read_to_string(directory.join("status"))
            .ok()
            .and_then(|status| process_threads(&status)),
    }
}

/// How many retired plugin libraries the plugin host keeps mapped, added up over the plugins that say
/// (`N of M retired plugin libraries retained (…)` in a plugin row's status); `None` when no row says.
#[must_use]
pub fn retired_libraries(rows: &[PluginRow]) -> Option<u64> {
    rows.iter()
        .filter_map(|row| {
            row.status
                .lines()
                .find(|fact| fact.contains("retired plugin libraries retained"))
                .and_then(|fact| fact.split_whitespace().next())
                .and_then(|count| count.parse::<u64>().ok())
        })
        .reduce(u64::saturating_add)
}

/// How bad a log line was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Warn,
    Error,
}

/// A warning or an error of the session's log, short: the level, then `role/component` and the message on one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub level: LogLevel,
    pub text: String,
}

impl LogEntry {
    /// The entry a log line is, in the session's plain format (`WARN   role/component  message  key=value`, the level
    /// padded to five columns and the component to a common width); `None` for any other line.
    #[must_use]
    pub fn of(line: &str) -> Option<Self> {
        let (word, rest) = line.split_once(char::is_whitespace)?;
        let level = match word {
            "WARN" => LogLevel::Warn,
            "ERROR" => LogLevel::Error,
            _ => return None,
        };
        let rest = rest.trim();
        let text = match rest.split_once(char::is_whitespace) {
            Some((place, message)) => format!("{place} {}", message.trim()),
            None => rest.to_owned(),
        };
        Some(Self { level, text })
    }
}

/// The last `count` warnings and errors among `lines`, oldest first.
#[must_use]
pub fn log_tail<'a>(lines: impl DoubleEndedIterator<Item = &'a str>, count: usize) -> Vec<LogEntry> {
    let mut found: Vec<LogEntry> = lines.rev().filter_map(LogEntry::of).take(count).collect();
    found.reverse();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_memory_is_known_once_the_session_measured_something() {
        assert!(!GpuMemory::default().is_known());
        assert!(
            GpuMemory {
                budget: 1,
                ..GpuMemory::default()
            }
            .is_known()
        );
        let memory = GpuMemory {
            total: 100,
            clients: 50,
            ..GpuMemory::default()
        };
        assert_eq!(memory.used(), 150);
    }

    #[test]
    fn plugin_strikes_are_read_from_name_and_count_and_a_name_may_hold_a_colon() {
        assert_eq!(
            PluginHost::strikes_of(["dock:0", "window-menu:2", "a:b:3", "broken", "x:y"]),
            [
                ("dock".to_owned(), 0),
                ("window-menu".to_owned(), 2),
                ("a:b".to_owned(), 3)
            ]
        );
        assert!(!Seat::default().is_known());
        assert!(
            Seat {
                modifiers: vec!["shift".to_owned()],
                ..Seat::default()
            }
            .is_known()
        );
    }

    #[test]
    fn counts_are_known_when_any_is_said() {
        assert!(!SessionCounts::default().is_known());
        assert!(
            SessionCounts {
                popups: Some(0),
                ..SessionCounts::default()
            }
            .is_known()
        );
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, text).expect("write");
    }

    #[test]
    fn the_host_gpu_reads_only_the_files_its_driver_has() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = dir.path().join("device");
        std::fs::create_dir_all(&device).expect("dir");
        assert_eq!(read_host_gpu(&device), None, "a driver with no figure says nothing");

        write(&device.join("gpu_busy_percent"), "37\n");
        assert_eq!(
            read_host_gpu(&device),
            Some(HostGpu {
                busy_percent: Some(37),
                ..HostGpu::default()
            }),
            "a driver with one file has that one figure"
        );

        write(&device.join("mem_info_vram_used"), "1073741824\n");
        write(&device.join("mem_info_vram_total"), "17179869184\n");
        write(&device.join("hwmon/hwmon3/temp1_input"), "64500\n");
        assert_eq!(
            read_host_gpu(&device),
            Some(HostGpu {
                busy_percent: Some(37),
                vram_used: Some(1 << 30),
                vram_total: Some(16 << 30),
                temperature: Some(64.5),
            })
        );
        write(&device.join("gpu_busy_percent"), "not a number\n");
        assert_eq!(
            read_host_gpu(&device).and_then(|gpu| gpu.busy_percent),
            None,
            "a file that is not a number is no figure"
        );
    }

    #[test]
    fn the_gpu_read_is_the_one_the_compositor_has_open_else_the_first_with_figures() {
        let dir = tempfile::tempdir().expect("a directory");
        let (proc, sys) = (dir.path().join("proc"), dir.path().join("sys"));
        // card0 is an integrated GPU with only memory figures, card1 a discrete one with a busy share.
        write(&sys.join("class/drm/card0/device/mem_info_vram_used"), "10\n");
        write(&sys.join("class/drm/card1/device/gpu_busy_percent"), "5\n");
        write(&sys.join("class/drm/card1/device/mem_info_vram_used"), "20\n");
        write(&sys.join("class/drm/renderD128/device/mem_info_vram_used"), "10\n");
        write(&sys.join("class/drm/card1-DP-1/device/gpu_busy_percent"), "9\n");
        assert_eq!(
            gpu_device(&proc, &sys, None),
            Some(sys.join("class/drm/card1/device")),
            "no process: the first card with a busy share; a connector is no card"
        );

        let fds = proc.join("400/fd");
        std::fs::create_dir_all(&fds).expect("dir");
        std::os::unix::fs::symlink("/dev/dri/renderD128", fds.join("7")).expect("link");
        std::os::unix::fs::symlink("/dev/null", fds.join("8")).expect("link");
        assert_eq!(
            gpu_device(&proc, &sys, Some(400)),
            Some(sys.join("class/drm/renderD128/device")),
            "the render node the compositor holds"
        );
        assert_eq!(
            gpu_device(&proc, &sys, Some(401)),
            Some(sys.join("class/drm/card1/device")),
            "a process with no fd directory: the first card"
        );
        assert_eq!(gpu_device(&proc, &dir.path().join("nothing"), None), None);
    }

    #[test]
    fn a_process_open_files_and_threads_are_counted() {
        let dir = tempfile::tempdir().expect("a directory");
        for fd in ["0", "1", "2", "5"] {
            write(&dir.path().join("77/fd").join(fd), "");
        }
        write(
            &dir.path().join("77/status"),
            "Name:\tgnoblin\nThreads:\t31\nVmRSS:\t100 kB\n",
        );
        assert_eq!(
            read_leak_figures(dir.path(), 77),
            LeakFigures {
                open_files: Some(4),
                threads: Some(31)
            }
        );
        assert_eq!(read_leak_figures(dir.path(), 78), LeakFigures::default());
        assert_eq!(process_threads("Name:\tx\n"), None);
    }

    fn row(name: &str, status: &str) -> PluginRow {
        PluginRow {
            name: name.to_owned(),
            state: "running".to_owned(),
            status: status.to_owned(),
            ..PluginRow::default()
        }
    }

    #[test]
    fn retired_libraries_add_up_over_the_plugins_that_say() {
        let rows = [
            row(
                "a",
                "generation 3 is running\n2 of 16 retired plugin libraries retained (1.5 MiB mapped)\n",
            ),
            row(
                "b",
                "generation 1 is running\n1 of 16 retired plugin libraries retained (812 KiB mapped, 1 unloaded)\n",
            ),
            row("c", "generation 1 is running\n"),
        ];
        assert_eq!(retired_libraries(&rows), Some(3));
        assert_eq!(retired_libraries(&rows[2..]), None, "no row says: not known");
        assert_eq!(retired_libraries(&[]), None);
    }

    #[test]
    fn the_log_tail_is_the_last_warnings_and_errors_oldest_first() {
        let lines = [
            "INFO   compositor/start  the session started",
            "WARN   compositor/render  a buffer was refused  id=4",
            "DEBUG  compositor/render  drew",
            "ERROR  plugins/dock       the plugin failed to load",
            "[devkit] a line of the devkit's own",
            "WARN   ipc/server  slow client",
            "WARNING is not a level",
            "ERROR",
        ];
        let tail = log_tail(lines.iter().copied(), 3);
        assert_eq!(
            tail,
            [
                LogEntry {
                    level: LogLevel::Warn,
                    text: "compositor/render a buffer was refused  id=4".to_owned()
                },
                LogEntry {
                    level: LogLevel::Error,
                    text: "plugins/dock the plugin failed to load".to_owned()
                },
                LogEntry {
                    level: LogLevel::Warn,
                    text: "ipc/server slow client".to_owned()
                },
            ],
            "the last three, the padding of the component column gone; a bare level and another word are no entry"
        );
        assert_eq!(log_tail(lines.iter().copied(), 10).len(), 3, "all there are");
        assert!(log_tail(std::iter::empty(), 5).is_empty());
    }
}
