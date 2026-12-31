//! The devkit's IPC connection to the session, and every action its menu has.
//!
//! A [`DevkitLink`] is one `gnoblin-client` connection on the session's IPC socket. The devkit runs as the session's own
//! user, so the connection is the session owner's and may call the owner members: the output members (`output.add`,
//! `output.remove`, `output.list`), `plugin.list`, `config.current`, `config.reload` and `capture.screen`. It subscribes
//! to the whole object graph and keeps the `session`, `output` and `window` objects, which is where the configuration
//! file, an output's place, size and scale come from. The outputs' pictures and the window's input are not the IPC's:
//! they go over the devkit link ([`crate::display`]).
//!
//! Every method is blocking and answers once the session did; the window runs them on a worker thread.

use std::collections::BTreeMap;
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gnoblin_client::unix::UnixTransport;
use gnoblin_client::wire::{OutputRow, PluginRow};
use gnoblin_client::{Client, ClientError, Event};
use gnoblin_model::{Fields, Filter, ObjectId, Observation, OperationOutcome, Value};

use crate::figures::{FocusedWindow, GpuMemory, PluginHost, Seat, SessionCounts};
use crate::plugins::{self, SwitchError};
use crate::stats::{CompositorFrames, RendererReport};

/// How often a wait looks at the graph again.
const POLL: Duration = Duration::from_millis(10);

/// The refresh rate a resized output is driven at when its mode states none, in hertz.
const DEFAULT_REFRESH: u32 = 60;

/// Why a devkit action failed.
#[derive(Debug)]
pub enum DevkitError {
    /// The IPC socket could not be reached, or the handshake failed.
    Connect(String),
    /// The session refused or failed an action.
    Session {
        /// What the devkit was doing.
        action: &'static str,
        /// The session's answer.
        error: ClientError,
    },
    /// A method of an object finished with a failure code.
    Failed {
        /// What the devkit was doing.
        action: &'static str,
        /// The code.
        code: String,
    },
    /// A plugin's switch could not be written.
    Switch(SwitchError),
    /// A file of the devkit's could not be written, or a socket opened.
    Io {
        /// What the devkit was doing.
        action: &'static str,
        /// The error.
        error: std::io::Error,
    },
    /// The session did not reach a state within the time given.
    Timeout(String),
}

impl std::fmt::Display for DevkitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(reason) => write!(formatter, "the session's IPC could not be reached: {reason}"),
            Self::Session { action, error } => write!(formatter, "{action}: {error}"),
            Self::Failed { action, code } => write!(formatter, "{action}: the session answered `{code}`"),
            Self::Switch(error) => write!(formatter, "{error}"),
            Self::Io { action, error } => write!(formatter, "{action}: {error}"),
            Self::Timeout(what) => write!(formatter, "the session did not reach {what} in time"),
        }
    }
}

impl std::error::Error for DevkitError {}

impl From<SwitchError> for DevkitError {
    fn from(error: SwitchError) -> Self {
        Self::Switch(error)
    }
}

/// One output of the session, as the devkit shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct DevkitOutput {
    /// Its number: what `output.remove` names it by.
    pub number: u64,
    /// Its `output` object.
    pub object: ObjectId,
    /// Its connector name.
    pub connector: String,
    /// Its left edge in the layout, in logical pixels.
    pub x: i64,
    /// Its top edge in the layout, in logical pixels.
    pub y: i64,
    /// Its width in logical pixels.
    pub width: u32,
    /// Its height in logical pixels.
    pub height: u32,
    /// Its scale.
    pub scale: f64,
    /// The factor it is composed above its mode; one is none.
    pub supersample: f64,
    /// Its mode, `<width>x<height>@<refresh>`.
    pub mode: String,
    /// The compositor's own frame timing for it (`frame_*`), once it presented frames.
    pub frames: Option<CompositorFrames>,
    /// What draws it (`renderer_*`), once the session reported it.
    pub renderer: Option<RendererReport>,
    /// The compositor's GPU memory on it (`gpu_memory_*`), once the session measured some.
    pub gpu_memory: Option<GpuMemory>,
}

impl DevkitOutput {
    /// The mode's size in pixels, read from [`DevkitOutput::mode`].
    #[must_use]
    pub fn pixels(&self) -> Option<(u32, u32)> {
        let size = self.mode.split('@').next()?;
        let (width, height) = size.split_once('x')?;
        Some((width.parse().ok()?, height.parse().ok()?))
    }

    /// The scale in percent, as `output.add` takes it.
    #[must_use]
    pub fn scale_percent(&self) -> u32 {
        percent(self.scale)
    }

    /// The two lines every place that shows an output uses ([`gnoblin_client::display`]).
    #[must_use]
    pub fn lines(&self) -> [String; 2] {
        gnoblin_client::display::output_lines(&self.connector, &self.mode, self.scale, self.supersample)
    }

    /// The refresh rate its mode names, rounded to whole hertz.
    #[must_use]
    pub fn refresh(&self) -> Option<u32> {
        gnoblin_client::display::OutputDisplay::new(&self.connector, &self.mode, self.scale, self.supersample)
            .and_then(|display| display.refresh)
    }
}

/// One window of the session.
#[derive(Clone, Debug, PartialEq)]
pub struct DevkitWindow {
    /// Its `window` object.
    pub object: ObjectId,
    /// Its title.
    pub title: String,
    /// Its application id.
    pub app_id: String,
    /// Its left edge in the layout.
    pub x: i64,
    /// Its top edge in the layout.
    pub y: i64,
    /// Its width.
    pub width: u32,
    /// Its height.
    pub height: u32,
    /// Whether it has the focus.
    pub focused: bool,
    /// Whether it stopped answering the compositor's pings.
    pub unresponsive: bool,
    /// Its buffer scale (`buffer_scale`), when the session says.
    pub scale: Option<f64>,
    /// Whether it is an X11 window (`xwayland`), when the session says.
    pub xwayland: Option<bool>,
    /// How many times a second it committed over the last second (`commit_rate`), when the session says.
    pub commit_rate: Option<f64>,
}

/// What the session says of itself besides its outputs, for the stats overlay: the focused window, the counts, the
/// plugin thread and the seat. Each is `None` while the session does not say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionFigures {
    pub focused: Option<FocusedWindow>,
    pub counts: Option<SessionCounts>,
    pub plugin_host: Option<PluginHost>,
    pub seat: Option<Seat>,
}

/// One object of the graph the devkit keeps: its type and properties.
#[derive(Clone, Debug)]
struct KeptObject {
    ty: String,
    properties: Fields,
}

/// The devkit's connection to the session.
pub struct DevkitLink {
    client: Client<UnixTransport>,
    /// The `session`, `output` and `window` objects, as the subscription last said.
    objects: BTreeMap<ObjectId, KeptObject>,
    /// The output number of each output object, from `output.list`.
    numbers: BTreeMap<ObjectId, (u64, String)>,
    /// The `config.kdl` plugin switches are written to.
    config: PathBuf,
}

impl std::fmt::Debug for DevkitLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DevkitLink")
            .field("objects", &self.objects.len())
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl DevkitLink {
    /// Connects to the session's IPC socket at `ipc` and subscribes to its graph. Plugin switches edit `config`.
    ///
    /// # Errors
    ///
    /// [`DevkitError::Connect`] when the socket or the handshake fails, [`DevkitError::Session`] when the subscription
    /// is refused.
    pub fn connect(ipc: &Path, config: PathBuf) -> Result<Self, DevkitError> {
        let transport =
            UnixTransport::connect(ipc).map_err(|error| DevkitError::Connect(format!("{}: {error}", ipc.display())))?;
        let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
        let mut client = Client::connect(transport, gnoblin_proto::Version::new(major, minor, patch))
            .map_err(|error| DevkitError::Connect(error.to_string()))?;
        let snapshot = client.subscribe(Filter::All).map_err(|error| DevkitError::Session {
            action: "subscribing to the session's objects",
            error,
        })?;
        let mut link = Self {
            client,
            objects: BTreeMap::new(),
            numbers: BTreeMap::new(),
            config,
        };
        for view in snapshot.objects() {
            link.keep(view.id(), view.ty().name(), view.properties().clone());
        }
        link.refresh_numbers()?;
        Ok(link)
    }

    /// The socket, for a poll that wakes when the session sent something.
    #[must_use]
    pub fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.client.wait_fd()
    }

    /// The `config.kdl` plugin switches edit.
    #[must_use]
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// Takes every change the session sent so far into the kept objects, without waiting. Answers whether an output
    /// changed.
    ///
    /// # Errors
    ///
    /// [`DevkitError::Session`] when the connection broke.
    pub fn pump(&mut self) -> Result<bool, DevkitError> {
        let mut outputs_changed = false;
        while self.client.has_input() {
            let event = self.client.next_event().map_err(|error| DevkitError::Session {
                action: "reading the session's changes",
                error,
            })?;
            let Event::Model(observation) = event else {
                continue;
            };
            match observation {
                Observation::Opened { view, .. } => {
                    outputs_changed |= view.ty().name() == "output";
                    self.keep(view.id(), view.ty().name(), view.properties().clone());
                }
                Observation::Changed {
                    object,
                    property,
                    value,
                    ..
                } => {
                    if let Some(kept) = self.objects.get_mut(&object) {
                        outputs_changed |= kept.ty == "output";
                        kept.properties.insert(property, value);
                    }
                }
                Observation::Closed { object, .. } => {
                    if let Some(kept) = self.objects.remove(&object) {
                        outputs_changed |= kept.ty == "output";
                    }
                    self.numbers.remove(&object);
                }
                _ => {}
            }
        }
        if outputs_changed
            && self
                .objects
                .iter()
                .any(|(object, kept)| kept.ty == "output" && !self.numbers.contains_key(object))
        {
            self.refresh_numbers()?;
        }
        Ok(outputs_changed)
    }

    /// The session's outputs, in output-number order, as of the last [`DevkitLink::pump`].
    #[must_use]
    pub fn outputs(&self) -> Vec<DevkitOutput> {
        let mut outputs: Vec<DevkitOutput> = self
            .objects
            .iter()
            .filter(|(_, kept)| kept.ty == "output")
            .filter_map(|(object, kept)| {
                let (number, connector) = self.numbers.get(object)?.clone();
                let properties = &kept.properties;
                Some(DevkitOutput {
                    number,
                    object: *object,
                    connector,
                    x: int(properties, "x"),
                    y: int(properties, "y"),
                    width: uint(properties, "width"),
                    height: uint(properties, "height"),
                    scale: double(properties, "scale").unwrap_or(1.0),
                    supersample: double(properties, "supersample").unwrap_or(1.0),
                    mode: text(properties, "mode"),
                    frames: compositor_frames(properties),
                    renderer: renderer_report(properties),
                    gpu_memory: gpu_memory(properties),
                })
            })
            .collect();
        outputs.sort_by_key(|output| output.number);
        outputs
    }

    /// The session's windows, as of the last [`DevkitLink::pump`].
    #[must_use]
    pub fn windows(&self) -> Vec<DevkitWindow> {
        windows_in(&self.objects)
    }

    /// What the session says of the focused window, its counts, the plugin thread and the seat, as of the last
    /// [`DevkitLink::pump`].
    #[must_use]
    pub fn figures(&self) -> SessionFigures {
        figures_of(&self.objects)
    }

    /// The file the session reads its configuration from (its `session` object's `config_file`), as of the last
    /// [`DevkitLink::pump`]; `None` from a session that reads none or does not say.
    #[must_use]
    pub fn config_file(&self) -> Option<PathBuf> {
        self.objects
            .values()
            .find(|kept| kept.ty == "session")
            .map(|kept| text(&kept.properties, "config_file"))
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    }

    /// The revision of the configuration in force (`config.current`), `None` before the session accepted one.
    ///
    /// # Errors
    ///
    /// The session's refusal.
    pub fn revision(&mut self) -> Result<Option<u64>, DevkitError> {
        self.client
            .configuration()
            .map(|current| current.map(|(revision, _)| revision))
            .map_err(|error| DevkitError::Session {
                action: "reading the configuration's revision",
                error,
            })
    }

    /// Pumps until `ready` answers something, or `patience` passes.
    ///
    /// # Errors
    ///
    /// [`DevkitError::Timeout`] naming `what`, or the connection's failure.
    pub fn wait_for<T>(
        &mut self,
        what: &str,
        patience: Duration,
        mut ready: impl FnMut(&Self) -> Option<T>,
    ) -> Result<T, DevkitError> {
        let deadline = Instant::now() + patience;
        loop {
            self.pump()?;
            if let Some(found) = ready(self) {
                return Ok(found);
            }
            if Instant::now() >= deadline {
                return Err(DevkitError::Timeout(what.to_owned()));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Adds a virtual output of `width` by `height` pixels at `scale_percent`, and waits (up to `patience`) until the
    /// session lays it out.
    ///
    /// # Errors
    ///
    /// The session's refusal (no virtual outputs on its backend, a size or scale out of range), or a timeout.
    pub fn add_output(
        &mut self,
        width: u32,
        height: u32,
        scale_percent: u32,
        patience: Duration,
    ) -> Result<DevkitOutput, DevkitError> {
        let row = self
            .client
            .output_add(width, height, scale_percent)
            .map_err(|error| DevkitError::Session {
                action: "adding an output",
                error,
            })?;
        self.wait_output(row.number, patience)
    }

    /// Waits until output `number` is laid out (its object is published with a size).
    ///
    /// # Errors
    ///
    /// A timeout, or the connection's failure.
    pub fn wait_output(&mut self, number: u64, patience: Duration) -> Result<DevkitOutput, DevkitError> {
        let deadline = Instant::now() + patience;
        loop {
            self.pump()?;
            if !self.numbers.values().any(|(known, _)| *known == number) {
                self.refresh_numbers()?;
            }
            if let Some(output) = self
                .outputs()
                .into_iter()
                .find(|output| output.number == number && output.width > 0 && output.height > 0)
            {
                return Ok(output);
            }
            if Instant::now() >= deadline {
                return Err(DevkitError::Timeout(format!("output {number} laid out")));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Removes the virtual output `number`.
    ///
    /// # Errors
    ///
    /// The session's refusal.
    pub fn remove_output(&mut self, number: u64) -> Result<(), DevkitError> {
        self.client.output_remove(number).map_err(|error| DevkitError::Session {
            action: "removing an output",
            error,
        })
    }

    /// Drives `output` at `width` by `height` pixels and `scale_percent`, through the output's `apply`, and waits for the
    /// session's answer.
    ///
    /// # Errors
    ///
    /// The session's refusal or failure code.
    pub fn resize_output(
        &mut self,
        output: ObjectId,
        width: u32,
        height: u32,
        scale_percent: u32,
    ) -> Result<(), DevkitError> {
        // The output keeps the refresh rate it has: the monitor the window is on states it ([`gnoblin_proto::devkit_link`]),
        // and a resize that said another one would undo that.
        let rate = self
            .outputs()
            .iter()
            .find(|known| known.object == output)
            .and_then(|known| known.mode.split_once('@').map(|(_, rate)| rate.trim().to_owned()))
            .filter(|rate| !rate.is_empty())
            .unwrap_or_else(|| DEFAULT_REFRESH.to_string());
        let mut arguments = Fields::new();
        arguments.insert("mode".to_owned(), Value::Text(format!("{width}x{height}@{rate}")));
        arguments.insert("scale".to_owned(), Value::Double(f64::from(scale_percent) / 100.0));
        let operation = self
            .client
            .call(output, "apply", &arguments)
            .map_err(|error| DevkitError::Session {
                action: "resizing an output",
                error,
            })?;
        match self
            .client
            .await_operation(operation)
            .map_err(|error| DevkitError::Session {
                action: "resizing an output",
                error,
            })? {
            OperationOutcome::Done | OperationOutcome::Value(_) => Ok(()),
            OperationOutcome::Failed(code) => Err(DevkitError::Failed {
                action: "resizing an output",
                code: code.as_str().to_owned(),
            }),
        }
    }

    /// Composes `output` at `factor` times its mode (1 is none), through the output's `apply` with only `supersample`
    /// (its mode, scale and place stay), and waits for the session's answer.
    ///
    /// # Errors
    ///
    /// The session's refusal (`supersample-refused`: a factor out of range, or a size past the renderer's limit).
    pub fn set_supersample(&mut self, output: ObjectId, factor: f64) -> Result<(), DevkitError> {
        let mut arguments = Fields::new();
        arguments.insert("supersample".to_owned(), Value::Double(factor));
        let operation = self
            .client
            .call(output, "apply", &arguments)
            .map_err(|error| DevkitError::Session {
                action: "supersampling an output",
                error,
            })?;
        match self
            .client
            .await_operation(operation)
            .map_err(|error| DevkitError::Session {
                action: "supersampling an output",
                error,
            })? {
            OperationOutcome::Done | OperationOutcome::Value(_) => Ok(()),
            OperationOutcome::Failed(code) => Err(DevkitError::Failed {
                action: "supersampling an output",
                code: code.as_str().to_owned(),
            }),
        }
    }

    /// Every plugin of the session, in load order, with its state.
    ///
    /// # Errors
    ///
    /// The session's refusal (no plugin host).
    pub fn plugins(&mut self) -> Result<Vec<PluginRow>, DevkitError> {
        self.client.plugin_list().map_err(|error| DevkitError::Session {
            action: "listing the plugins",
            error,
        })
    }

    /// Turns the plugin `name` on or off in the session's `config.kdl` ([`crate::plugins::set_plugin_enabled`]). The
    /// session's configuration watcher applies it; [`DevkitLink::plugins`] shows the plugin's new state once it has.
    ///
    /// # Errors
    ///
    /// [`DevkitError::Switch`].
    pub fn set_plugin(&mut self, name: &str, enabled: bool) -> Result<(), DevkitError> {
        plugins::set_plugin_enabled(&self.config, name, enabled).map_err(DevkitError::from)
    }

    /// Whether the session's `config.kdl` turns `name` on.
    ///
    /// # Errors
    ///
    /// [`DevkitError::Switch`] when the file cannot be read.
    pub fn plugin_enabled(&self, name: &str) -> Result<bool, DevkitError> {
        plugins::plugin_enabled(&self.config, name).map_err(DevkitError::from)
    }

    /// Reloads the session's configuration and answers the revision it holds.
    ///
    /// # Errors
    ///
    /// The session's refusal (the document has an error, nothing reloads it).
    pub fn reload(&mut self) -> Result<u64, DevkitError> {
        self.client
            .reload_config()
            .map(|committed| committed.revision)
            .map_err(|error| DevkitError::Session {
                action: "reloading the configuration",
                error,
            })
    }

    /// Takes a still picture of the session's screen, as the display shows it, and writes it to `path` as PNG.
    ///
    /// # Errors
    ///
    /// The session's refusal (locked, no output), or the write's error.
    pub fn screenshot(&mut self, path: &Path) -> Result<(), DevkitError> {
        let png = self
            .client
            .capture_screen_display()
            .map_err(|error| DevkitError::Session {
                action: "taking a screenshot",
                error,
            })?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| DevkitError::Io {
                action: "making the screenshot's directory",
                error,
            })?;
        }
        std::fs::write(path, png).map_err(|error| DevkitError::Io {
            action: "writing the screenshot",
            error,
        })
    }

    /// Keeps a `session`, `output` or `window` object.
    fn keep(&mut self, object: ObjectId, ty: &str, properties: Fields) {
        if matches!(ty, "session" | "output" | "window" | "plugin_host" | "seat") {
            self.objects.insert(
                object,
                KeptObject {
                    ty: ty.to_owned(),
                    properties,
                },
            );
        }
    }

    /// Reads which output number each output object has.
    fn refresh_numbers(&mut self) -> Result<(), DevkitError> {
        let rows: Vec<OutputRow> = self.client.output_list().map_err(|error| DevkitError::Session {
            action: "listing the outputs",
            error,
        })?;
        self.numbers = rows
            .into_iter()
            .filter(|row| row.object != 0)
            .map(|row| (ObjectId::new(row.object), (row.number, row.connector)))
            .collect();
        Ok(())
    }
}

/// A scale as percent, rounded.
#[must_use]
pub fn percent(scale: f64) -> u32 {
    let rounded = (scale * 100.0).round();
    if rounded.is_finite() && rounded >= 1.0 && rounded <= f64::from(u32::MAX) {
        // The range is checked above, so the conversion keeps the value.
        rounded as u32
    } else {
        100
    }
}

fn int(properties: &Fields, name: &str) -> i64 {
    match properties.get(name) {
        Some(Value::Int(value)) => *value,
        Some(Value::Uint(value)) => i64::try_from(*value).unwrap_or(i64::MAX),
        _ => 0,
    }
}

fn uint(properties: &Fields, name: &str) -> u32 {
    match properties.get(name) {
        Some(Value::Uint(value)) => u32::try_from(*value).unwrap_or(u32::MAX),
        Some(Value::Int(value)) => u32::try_from(*value).unwrap_or(0),
        _ => 0,
    }
}

fn double(properties: &Fields, name: &str) -> Option<f64> {
    match properties.get(name) {
        Some(Value::Double(value)) => Some(*value),
        _ => None,
    }
}

/// The compositor's frame figures in an `output` object's properties, or `None` before it presented frames (or from a
/// session that does not publish them).
fn compositor_frames(properties: &Fields) -> Option<CompositorFrames> {
    // A count published as a double is a whole number below 2^53, which the conversion keeps.
    let count = |name: &str| double(properties, name).map_or(0, |value| value as u64);
    let presented = count("frame_presented_total");
    (presented > 0).then(|| CompositorFrames {
        draw_ms: double(properties, "frame_draw_ms").unwrap_or(0.0),
        draw_max_ms: double(properties, "frame_draw_max_ms").unwrap_or(0.0),
        interval_ms: double(properties, "frame_interval_ms").unwrap_or(0.0),
        interval_max_ms: double(properties, "frame_interval_max_ms").unwrap_or(0.0),
        missed: count("frame_missed_total"),
        presented,
    })
}

/// The `window` objects of `objects`.
fn windows_in(objects: &BTreeMap<ObjectId, KeptObject>) -> Vec<DevkitWindow> {
    objects
        .iter()
        .filter(|(_, kept)| kept.ty == "window")
        .map(|(object, kept)| DevkitWindow {
            object: *object,
            title: text(&kept.properties, "title"),
            app_id: text(&kept.properties, "app_id"),
            x: int(&kept.properties, "x"),
            y: int(&kept.properties, "y"),
            width: uint(&kept.properties, "width"),
            height: uint(&kept.properties, "height"),
            focused: flag(&kept.properties, "focused").unwrap_or(false),
            unresponsive: flag(&kept.properties, "unresponsive").unwrap_or(false),
            scale: double(&kept.properties, "buffer_scale"),
            xwayland: flag(&kept.properties, "xwayland"),
            commit_rate: double(&kept.properties, "commit_rate"),
        })
        .collect()
}

/// What `objects` say of the focused window, the session's counts, the plugin thread and the seat.
fn figures_of(objects: &BTreeMap<ObjectId, KeptObject>) -> SessionFigures {
    let of_type = |ty: &str| objects.values().find(|kept| kept.ty == ty).map(|kept| &kept.properties);
    let windows = windows_in(objects);
    let counts = of_type("session").map(|properties| SessionCounts {
        // A session that does not count its windows still lists them.
        windows: count(properties, "window_count").or_else(|| u64::try_from(windows.len()).ok()),
        clients: count(properties, "client_count"),
        layer_surfaces: count(properties, "layer_surface_count"),
        popups: count(properties, "popup_count"),
    });
    SessionFigures {
        focused: windows
            .into_iter()
            .find(|window| window.focused)
            .map(|window| FocusedWindow {
                app_id: window.app_id,
                title: window.title,
                width: window.width,
                height: window.height,
                scale: window.scale,
                xwayland: window.xwayland,
                commit_rate: window.commit_rate,
                unresponsive: window.unresponsive,
            }),
        counts,
        plugin_host: of_type("plugin_host").map(plugin_host),
        seat: of_type("seat").map(seat),
    }
}

fn flag(properties: &Fields, name: &str) -> Option<bool> {
    match properties.get(name) {
        Some(Value::Bool(value)) => Some(*value),
        _ => None,
    }
}

/// A count the session publishes as an unsigned integer.
fn count(properties: &Fields, name: &str) -> Option<u64> {
    match properties.get(name) {
        Some(Value::Uint(value)) => Some(*value),
        Some(Value::Int(value)) => u64::try_from(*value).ok(),
        _ => None,
    }
}

/// The texts of a list property; none for a property that is not a list.
fn texts(properties: &Fields, name: &str) -> Vec<String> {
    match properties.get(name) {
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::Text(value) => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// An output's GPU memory from its `gpu_memory_*` properties, or `None` before the session measured any (or from a
/// session that does not publish them).
fn gpu_memory(properties: &Fields) -> Option<GpuMemory> {
    // A byte count published as a double is a whole number below 2^53, which the conversion keeps.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bytes = |name: &str| double(properties, name).map_or(0, |value| value.max(0.0) as u64);
    let memory = GpuMemory {
        target: bytes("gpu_memory_target_bytes"),
        scratch: bytes("gpu_memory_scratch_bytes"),
        staging: bytes("gpu_memory_staging_bytes"),
        views: bytes("gpu_memory_views_bytes"),
        capture: bytes("gpu_memory_capture_bytes"),
        total: bytes("gpu_memory_bytes"),
        clients: bytes("gpu_memory_clients_bytes"),
        budget: bytes("gpu_memory_budget_bytes"),
        refused: bytes("gpu_memory_refused_total"),
        evicted: bytes("gpu_memory_evicted_total"),
    };
    memory.is_known().then_some(memory)
}

/// The `plugin_host` object's figures.
fn plugin_host(properties: &Fields) -> PluginHost {
    let strikes = texts(properties, "strikes");
    PluginHost {
        turn_max_ms: double(properties, "turn_max_ms").unwrap_or(0.0),
        turn_max_plugin: text(properties, "turn_max_plugin"),
        strikes: PluginHost::strikes_of(strikes.iter().map(String::as_str)),
    }
}

/// The `seat` object's figures.
fn seat(properties: &Fields) -> Seat {
    Seat {
        pointer_output: text(properties, "pointer_output"),
        pointer_x: double(properties, "pointer_x").unwrap_or(0.0),
        pointer_y: double(properties, "pointer_y").unwrap_or(0.0),
        pointer_surface: text(properties, "pointer_surface"),
        pointer_owner_kind: text(properties, "pointer_owner_kind"),
        pointer_owner: text(properties, "pointer_owner"),
        keyboard_layout: text(properties, "keyboard_layout"),
        modifiers: texts(properties, "modifiers"),
    }
}

/// What draws an output, from an `output` object's properties, or `None` before the session reported it (or from a
/// session that does not).
fn renderer_report(properties: &Fields) -> Option<RendererReport> {
    let kind = text(properties, "renderer_kind");
    (!kind.is_empty()).then(|| RendererReport {
        kind,
        api_version: text(properties, "renderer_api_version"),
        device: text(properties, "renderer_device"),
        driver: text(properties, "renderer_driver"),
        driver_info: text(properties, "renderer_driver_info"),
    })
}

fn text(properties: &Fields, name: &str) -> String {
    match properties.get(name) {
        Some(Value::Text(value)) => value.clone(),
        _ => String::new(),
    }
}

/// The path a screenshot is written to: `gnoblin-devkit-<seconds since the epoch>.png` in `$XDG_PICTURES_DIR`, else
/// `~/Pictures`, else the working directory.
#[must_use]
pub fn screenshot_path() -> PathBuf {
    let directory = std::env::var_os("XDG_PICTURES_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join("Pictures"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    directory.join(format!("gnoblin-devkit-{seconds}.png"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outputs_pixels_come_from_its_mode_and_its_scale_is_percent() {
        let output = DevkitOutput {
            number: 1,
            object: ObjectId::new(4),
            connector: "HEADLESS-2".to_owned(),
            x: 0,
            y: 0,
            width: 640,
            height: 400,
            scale: 1.5,
            supersample: 2.0,
            mode: "960x600@60".to_owned(),
            frames: None,
            renderer: None,
            gpu_memory: None,
        };
        assert_eq!(output.pixels(), Some((960, 600)));
        assert_eq!(output.scale_percent(), 150);
        assert_eq!(
            output.lines(),
            [
                "HEADLESS-2  960x600@60  scale 1.50  supersample 2.00",
                "            logical 640x400  render 1920x1200 @3.00",
            ]
        );
        assert_eq!(output.refresh(), Some(60));
        assert_eq!(percent(1.25), 125);
        assert_eq!(percent(f64::NAN), 100);
        let unread = DevkitOutput {
            mode: String::new(),
            ..output
        };
        assert_eq!(unread.pixels(), None);
    }

    fn fields(entries: Vec<(&str, Value)>) -> Fields {
        entries
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect()
    }

    #[test]
    fn gpu_memory_is_read_from_the_outputs_properties_and_absent_when_nothing_was_measured() {
        assert_eq!(gpu_memory(&fields(vec![])), None, "a session that publishes none");
        assert_eq!(
            gpu_memory(&fields(vec![("gpu_memory_bytes", Value::Double(0.0))])),
            None,
            "an output with nothing measured yet"
        );
        let memory = gpu_memory(&fields(vec![
            ("gpu_memory_target_bytes", Value::Double(8_294_400.0)),
            ("gpu_memory_scratch_bytes", Value::Double(1_000.0)),
            ("gpu_memory_bytes", Value::Double(9_000_000.0)),
            ("gpu_memory_clients_bytes", Value::Double(50_000_000.0)),
            ("gpu_memory_budget_bytes", Value::Double(2e9)),
            ("gpu_memory_refused_total", Value::Double(3.0)),
            ("gpu_memory_evicted_total", Value::Double(4096.0)),
        ]))
        .expect("measured");
        assert_eq!(
            (
                memory.target,
                memory.scratch,
                memory.total,
                memory.clients,
                memory.budget
            ),
            (8_294_400, 1_000, 9_000_000, 50_000_000, 2_000_000_000)
        );
        assert_eq!((memory.refused, memory.evicted, memory.views), (3, 4096, 0));
    }

    #[test]
    fn the_figures_of_the_session_come_from_its_objects_and_each_is_absent_while_unsaid() {
        let mut link_objects = BTreeMap::new();
        let mut add = |id: u64, ty: &str, entries: Vec<(&str, Value)>| {
            link_objects.insert(
                ObjectId::new(id),
                KeptObject {
                    ty: ty.to_owned(),
                    properties: fields(entries),
                },
            );
        };
        add(
            1,
            "session",
            vec![("client_count", Value::Uint(3)), ("popup_count", Value::Uint(1))],
        );
        add(
            2,
            "window",
            vec![
                ("title", Value::Text("Notes".to_owned())),
                ("app_id", Value::Text("org.example.Notes".to_owned())),
                ("width", Value::Uint(640)),
                ("height", Value::Uint(480)),
                ("focused", Value::Bool(true)),
                ("buffer_scale", Value::Double(1.5)),
                ("xwayland", Value::Bool(false)),
                ("commit_rate", Value::Double(59.5)),
            ],
        );
        add(3, "window", vec![("focused", Value::Bool(false))]);
        add(
            4,
            "plugin_host",
            vec![
                ("turn_max_ms", Value::Double(12.5)),
                ("turn_max_plugin", Value::Text("dock".to_owned())),
                (
                    "strikes",
                    Value::List(vec![Value::Text("dock:1".to_owned()), Value::Text("menu:0".to_owned())]),
                ),
            ],
        );
        let link = figures_of(&link_objects);
        assert_eq!(
            link.focused,
            Some(FocusedWindow {
                app_id: "org.example.Notes".to_owned(),
                title: "Notes".to_owned(),
                width: 640,
                height: 480,
                scale: Some(1.5),
                xwayland: Some(false),
                commit_rate: Some(59.5),
                unresponsive: false,
            })
        );
        assert_eq!(
            link.counts,
            Some(SessionCounts {
                windows: Some(2),
                clients: Some(3),
                layer_surfaces: None,
                popups: Some(1),
            }),
            "the windows are counted from the objects when the session does not count them"
        );
        let host = link.plugin_host.expect("the plugin host");
        assert_eq!((host.turn_max_ms, host.turn_max_plugin.as_str()), (12.5, "dock"));
        assert_eq!(host.strikes, [("dock".to_owned(), 1), ("menu".to_owned(), 0)]);
        assert_eq!(link.seat, None, "the session published no seat");
        assert_eq!(figures_of(&BTreeMap::new()), SessionFigures::default());
    }

    #[test]
    fn a_screenshot_is_named_for_its_time_in_the_pictures_directory() {
        let path = screenshot_path();
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        assert!(name.starts_with("gnoblin-devkit-") && name.ends_with(".png"), "{name}");
    }
}
