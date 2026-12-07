//! The session thread: the one owner of the IPC link and of the EI sender.
//!
//! Every [`DevkitLink`] call blocks until the session answers, so none runs on the window's thread. The window sends
//! [`SessionCommand`]s (actions and input) and reads [`Update`]s; the thread keeps, for each output, a screen cast and its
//! PipeWire receiver, and one EIS connection for all of them:
//!
//! - a cast is (re)started when its output appears or changes shape (mode, scale or logical size: a stream keeps the
//!   shape it was started with), and again a few seconds after its receiver failed;
//! - the EIS connection is made again whenever the layout changes, because its absolute regions are the outputs it was
//!   connected with, and again a second after the session ended it;
//! - while the stats overlay is shown, the session's configuration and plugins are read once a
//!   [`gnoblin_devkit::status::POLL`] and sent when they changed ([`StatusWatch`]).
//!
//! The thread outlives one session: the window makes it let go of its session before a restart stops it
//! ([`SessionWorker::detach`]) and hands it the next one ([`SessionWorker::attach`]), and a session whose connection
//! breaks leaves it waiting for the next, so the host keyboard's sender stays good across restarts.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use gnoblin_client::wire::PluginRow;
use gnoblin_devkit::input::EiSender;
use gnoblin_devkit::link::{DevkitLink, DevkitOutput, screenshot_path};
use gnoblin_devkit::status::{SessionStatus, StatusWatch};
use gnoblin_devkit::stream::CastReceiver;

/// How long one turn waits for a command before it looks at the session again.
const TURN: Duration = Duration::from_millis(8);

/// How long after a failure a cast or the EIS connection is tried again.
const RETRY: Duration = Duration::from_secs(3);

/// How long the plugin list is read again after a switch, waiting for the session to apply it: as long as the window
/// waits before it fails the switch.
const PLUGIN_WATCH: Duration = gnoblin_devkit::switches::APPLY_TIMEOUT;

/// How often the plugin list is read while it is watched.
const PLUGIN_POLL: Duration = Duration::from_millis(250);

/// One input event for the session, in its layout's logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SessionInput {
    /// The pointer moved to `(x, y)`.
    Motion { x: f64, y: f64 },
    /// The evdev button `code` was pressed or released.
    Button { code: u32, pressed: bool },
    /// A smooth scroll by `(dx, dy)` logical pixels.
    Scroll { dx: f64, dy: f64 },
    /// A wheel scroll by `(dx, dy)` 120ths of a detent.
    ScrollDiscrete { dx: i32, dy: i32 },
    /// The end of a smooth scroll.
    ScrollStop,
    /// The evdev key `code` was pressed or released.
    Key { code: u32, pressed: bool },
    /// The emulated touch point went down at `(x, y)`.
    TouchDown { x: f64, y: f64 },
    /// The emulated touch point moved to `(x, y)`.
    TouchMotion { x: f64, y: f64 },
    /// The emulated touch point was lifted.
    TouchUp,
}

/// What the window asks of the session.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionCommand {
    /// Add a virtual output of `width` by `height` pixels at `scale_percent`.
    AddOutput {
        width: u32,
        height: u32,
        scale_percent: u32,
    },
    /// Remove output `number`.
    RemoveOutput(u64),
    /// Compose output `number` at `percent` % of its mode on each side (100 is none).
    Supersample { number: u64, percent: u32 },
    /// Drive output `number` at `width` by `height` pixels and `scale_percent`.
    Resize {
        number: u64,
        width: u32,
        height: u32,
        scale_percent: u32,
    },
    /// Send input.
    Input(SessionInput),
    /// Turn a plugin on or off in `config.kdl`.
    SetPlugin { name: String, enabled: bool },
    /// Read the plugin list.
    RefreshPlugins,
    /// Reload the session's configuration.
    Reload,
    /// Write a screenshot of the session.
    Screenshot,
    /// Read the session's configuration and plugins for the stats overlay while it is shown (`true`), or stop (`false`).
    WatchStatus(bool),
}

/// What the session thread tells the window.
pub enum Update {
    /// The session's outputs changed.
    Outputs(Vec<DevkitOutput>),
    /// Output `number` has a new cast; the window shows this receiver's frames from now on.
    Cast { number: u64, receiver: Arc<CastReceiver> },
    /// The plugin list, as the session reports it.
    Plugins(Vec<PluginRow>),
    /// The switch of plugin `name` to `enabled` was written to `config.kdl`, or why it was not.
    PluginWritten {
        name: String,
        enabled: bool,
        result: Result<(), String>,
    },
    /// Whether input reaches the session.
    InputReady(bool),
    /// A line for the status bar (and the log).
    Message(String),
    /// The session's configuration and plugins changed, as the stats overlay shows them.
    Status(SessionStatus),
    /// The connection to the session broke. The thread waits for another session ([`SessionWorker::attach`]).
    Ended(String),
}

/// A change of the session the thread serves.
enum LinkChange {
    /// Let go of the session (its casts and its input end), then answer on the sender; the thread waits for the next.
    Detach(Sender<()>),
    /// Serve this session from now on.
    Attach(Box<DevkitLink>),
}

/// How long [`SessionWorker::detach`] waits for the thread to let go.
const DETACH_PATIENCE: Duration = Duration::from_secs(10);

/// The handle the window keeps: commands go in, and dropping it ends the thread.
pub struct SessionWorker {
    commands: Option<Sender<SessionCommand>>,
    links: Option<Sender<LinkChange>>,
    thread: Option<JoinHandle<()>>,
}

impl SessionWorker {
    /// Starts the thread on `link`; `updates` reaches the window, which `ctx` repaints after each update. With `gpu`
    /// (the window imports dmabufs) each output's cast takes the session's GPU buffers when it offers them.
    pub fn spawn(link: DevkitLink, ctx: egui::Context, updates: Sender<Update>, gpu: bool) -> std::io::Result<Self> {
        let (commands, received) = std::sync::mpsc::channel();
        let (links, changes) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("devkit-session".to_owned())
            .spawn(move || {
                let mut state = SessionThread {
                    link,
                    ctx,
                    gpu,
                    updates,
                    casts: BTreeMap::new(),
                    input: None,
                    input_retry: None,
                    input_ready: false,
                    layout: Vec::new(),
                    outputs: Vec::new(),
                    plugin_watch: None,
                    next_plugin_poll: Instant::now(),
                    status: StatusWatch::default(),
                    status_shown: false,
                };
                state.run(&received, &changes);
            })?;
        Ok(Self {
            commands: Some(commands),
            links: Some(links),
            thread: Some(thread),
        })
    }

    /// Makes the thread let go of its session (its casts and its input end) before the session is stopped, and waits
    /// up to [`DETACH_PATIENCE`] for it; answers whether it did.
    pub fn detach(&self) -> bool {
        let (ack, done) = std::sync::mpsc::channel();
        self.links
            .as_ref()
            .is_some_and(|links| links.send(LinkChange::Detach(ack)).is_ok())
            && done.recv_timeout(DETACH_PATIENCE).is_ok()
    }

    /// Makes the thread serve the session `link` is connected to: its outputs, casts, input and plugin list start over.
    /// Commands queued for the session it let go of are dropped.
    pub fn attach(&self, link: DevkitLink) -> bool {
        self.links
            .as_ref()
            .is_some_and(|links| links.send(LinkChange::Attach(Box::new(link))).is_ok())
    }

    /// A sender for commands, for the host keyboard's thread.
    pub fn sender(&self) -> Option<Sender<SessionCommand>> {
        self.commands.clone()
    }

    /// Queues `command`; answers whether the thread still runs.
    pub fn send(&self, command: SessionCommand) -> bool {
        self.commands
            .as_ref()
            .is_some_and(|commands| commands.send(command).is_ok())
    }
}

impl Drop for SessionWorker {
    fn drop(&mut self) {
        // Every sender gone ends the thread's loop: the window's here, the key reader's when its thread ended first.
        self.commands = None;
        self.links = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One output's cast.
struct OutputCast {
    session: String,
    shape: CastShape,
    receiver: Arc<CastReceiver>,
    failed_at: Option<Instant>,
}

/// What a cast's stream is shaped by: it is started again when any of it changes.
#[derive(Clone, Debug, PartialEq)]
struct CastShape {
    mode: String,
    scale_percent: u32,
    width: u32,
    height: u32,
}

impl CastShape {
    fn of(output: &DevkitOutput) -> Self {
        Self {
            mode: output.mode.clone(),
            scale_percent: output.scale_percent(),
            width: output.width,
            height: output.height,
        }
    }
}

/// The layout as the EIS regions see it: an output's number, place and logical size.
type Region = (u64, i64, i64, u32, u32);

struct SessionThread {
    link: DevkitLink,
    ctx: egui::Context,
    /// Whether the window imports dmabufs, so a cast takes GPU buffers.
    gpu: bool,
    updates: Sender<Update>,
    casts: BTreeMap<u64, OutputCast>,
    input: Option<(String, EiSender)>,
    input_retry: Option<Instant>,
    input_ready: bool,
    layout: Vec<Region>,
    outputs: Vec<DevkitOutput>,
    plugin_watch: Option<Instant>,
    next_plugin_poll: Instant,
    /// The stats overlay's reads of the session, while it is shown ([`SessionThread::status_shown`]).
    status: StatusWatch,
    status_shown: bool,
}

/// Why the thread stopped serving its session.
enum Served {
    /// The window is gone: the thread ends.
    Quit,
    /// The window asked it to let go (answer on the sender once it has), or the session ended (`None`).
    Detached(Option<Sender<()>>),
}

impl SessionThread {
    fn run(&mut self, commands: &Receiver<SessionCommand>, links: &Receiver<LinkChange>) {
        loop {
            let served = self.serve(commands, links);
            self.shut_down();
            self.set_input_ready(false);
            match served {
                Served::Quit => return,
                Served::Detached(ack) => {
                    if let Some(ack) = ack {
                        let _ = ack.send(());
                    }
                }
            }
            // Waits for the next session; every sender gone (the window dropped its worker) ends the thread.
            loop {
                match links.recv() {
                    Ok(LinkChange::Attach(link)) => {
                        while commands.try_recv().is_ok() {}
                        self.begin(*link);
                        break;
                    }
                    Ok(LinkChange::Detach(ack)) => {
                        let _ = ack.send(());
                    }
                    Err(_) => return,
                }
            }
        }
    }

    /// Takes `link`'s session as the one served, with nothing of the one before kept.
    fn begin(&mut self, link: DevkitLink) {
        self.link = link;
        self.layout.clear();
        self.outputs.clear();
        self.input_retry = None;
        self.plugin_watch = None;
        self.status = StatusWatch::default();
    }

    /// Serves the session until the window is gone, asks to let go, or the session ends.
    fn serve(&mut self, commands: &Receiver<SessionCommand>, links: &Receiver<LinkChange>) -> Served {
        self.reconcile();
        self.refresh_plugins();
        loop {
            match links.try_recv() {
                Ok(LinkChange::Detach(ack)) => return Served::Detached(Some(ack)),
                // A session handed over while one is served replaces it.
                Ok(LinkChange::Attach(link)) => {
                    self.shut_down();
                    self.set_input_ready(false);
                    self.begin(*link);
                    self.reconcile();
                    self.refresh_plugins();
                }
                Err(_) => {}
            }
            match commands.recv_timeout(TURN) {
                Ok(command) => {
                    self.handle(command);
                    while let Ok(command) = commands.try_recv() {
                        self.handle(command);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Served::Quit,
            }
            match self.link.pump() {
                Ok(true) => self.reconcile(),
                Ok(false) => self.retry_failed(),
                Err(error) => {
                    self.send(Update::Ended(error.to_string()));
                    return Served::Detached(None);
                }
            }
            self.pump_input();
            self.watch_plugins();
            self.watch_status();
        }
    }

    fn handle(&mut self, command: SessionCommand) {
        match command {
            SessionCommand::AddOutput {
                width,
                height,
                scale_percent,
            } => match self
                .link
                .add_output(width, height, scale_percent, Duration::from_secs(10))
            {
                Ok(output) => {
                    self.message(format!("added {} ({width}x{height})", output.connector));
                    self.reconcile();
                }
                Err(error) => self.message(error.to_string()),
            },
            SessionCommand::RemoveOutput(number) => {
                if let Err(error) = self.link.remove_output(number) {
                    self.message(error.to_string());
                }
            }
            SessionCommand::Supersample { number, percent } => {
                let Some(object) = self
                    .outputs
                    .iter()
                    .find(|output| output.number == number)
                    .map(|output| output.object)
                else {
                    return;
                };
                if let Err(error) = self.link.set_supersample(object, f64::from(percent) / 100.0) {
                    self.message(error.to_string());
                }
            }
            SessionCommand::Resize {
                number,
                width,
                height,
                scale_percent,
            } => {
                let Some(object) = self
                    .outputs
                    .iter()
                    .find(|output| output.number == number)
                    .map(|output| output.object)
                else {
                    return;
                };
                if let Err(error) = self.link.resize_output(object, width, height, scale_percent) {
                    self.message(error.to_string());
                }
            }
            SessionCommand::Input(input) => self.send_input(input),
            SessionCommand::SetPlugin { name, enabled } => {
                let result = self.link.set_plugin(&name, enabled).map_err(|error| error.to_string());
                match &result {
                    Ok(()) => {
                        self.message(format!("{name} {enabled} written to {}", self.link.config().display()));
                        self.plugin_watch = Some(Instant::now() + PLUGIN_WATCH);
                        self.next_plugin_poll = Instant::now();
                    }
                    Err(error) => self.message(format!("{name} {enabled}: {error}")),
                }
                self.send(Update::PluginWritten { name, enabled, result });
            }
            SessionCommand::RefreshPlugins => self.refresh_plugins(),
            SessionCommand::Reload => match self.link.reload() {
                Ok(revision) => {
                    self.message(format!("configuration reloaded (revision {revision})"));
                    self.plugin_watch = Some(Instant::now() + PLUGIN_WATCH);
                }
                Err(error) => self.message(error.to_string()),
            },
            SessionCommand::Screenshot => {
                let path: PathBuf = screenshot_path();
                match self.link.screenshot(&path) {
                    Ok(()) => self.message(format!("screenshot written to {}", path.display())),
                    Err(error) => self.message(error.to_string()),
                }
            }
            SessionCommand::WatchStatus(shown) => {
                self.status_shown = shown;
                if !shown {
                    self.status.pause();
                }
            }
        }
    }

    /// Brings the casts and the EIS connection in line with the session's outputs.
    fn reconcile(&mut self) {
        let outputs = self.link.outputs();
        if outputs != self.outputs {
            self.outputs.clone_from(&outputs);
            self.send(Update::Outputs(outputs.clone()));
        }
        let gone: Vec<u64> = self
            .casts
            .keys()
            .copied()
            .filter(|number| !outputs.iter().any(|output| output.number == *number))
            .collect();
        for number in gone {
            if let Some(cast) = self.casts.remove(&number) {
                let _ = self.link.end_cast(&cast.session);
            }
        }
        for output in &outputs {
            let shape = CastShape::of(output);
            let current = self.casts.get(&output.number).map(|cast| &cast.shape);
            if output.width > 0 && current != Some(&shape) {
                self.start_cast(output.number, shape);
            }
        }
        let layout: Vec<Region> = outputs
            .iter()
            .map(|output| (output.number, output.x, output.y, output.width, output.height))
            .collect();
        if layout != self.layout {
            self.layout = layout;
            self.connect_input();
        }
    }

    /// Starts output `number`'s cast again: ends the old one, starts a new one and hands its receiver to the window.
    fn start_cast(&mut self, number: u64, shape: CastShape) {
        if let Some(old) = self.casts.remove(&number) {
            let _ = self.link.end_cast(&old.session);
        }
        let (session, stream) = match self.link.start_cast(number) {
            Ok(started) => started,
            Err(error) => {
                self.message(format!("output {number}: {error}"));
                return;
            }
        };
        let ctx = self.ctx.clone();
        let wake = move || ctx.request_repaint_of(egui::ViewportId::ROOT);
        let connected = if self.gpu {
            CastReceiver::connect_taking_gpu(None, stream.node, wake)
        } else {
            CastReceiver::connect(None, stream.node, wake)
        };
        match connected {
            Ok(receiver) => {
                let receiver = Arc::new(receiver);
                self.casts.insert(
                    number,
                    OutputCast {
                        session,
                        shape,
                        receiver: Arc::clone(&receiver),
                        failed_at: None,
                    },
                );
                self.send(Update::Cast { number, receiver });
            }
            Err(error) => {
                let _ = self.link.end_cast(&session);
                self.message(format!("output {number}: the cast receiver could not start: {error}"));
            }
        }
    }

    /// Starts again a cast whose receiver failed [`RETRY`] ago, and the EIS connection when its retry is due.
    fn retry_failed(&mut self) {
        let now = Instant::now();
        let mut restart = Vec::new();
        for (number, cast) in &mut self.casts {
            let Some(failure) = cast.receiver.failure() else {
                continue;
            };
            match cast.failed_at {
                None => {
                    cast.failed_at = Some(now);
                    restart.push((*number, None, Some(failure)));
                }
                Some(at) if now.duration_since(at) >= RETRY => restart.push((*number, Some(cast.shape.clone()), None)),
                Some(_) => {}
            }
        }
        for (number, shape, failure) in restart {
            if let Some(failure) = failure {
                self.message(format!(
                    "output {number}: {failure}; trying again in {} s",
                    RETRY.as_secs()
                ));
            }
            if let Some(shape) = shape {
                self.start_cast(number, shape);
            }
        }
        if self.input_retry.is_some_and(|at| now >= at) {
            self.connect_input();
        }
    }

    /// Makes the EIS connection again, for the layout as it is now.
    fn connect_input(&mut self) {
        if let Some((session, _)) = self.input.take() {
            let _ = self.link.end_input(&session);
        }
        self.input_retry = None;
        self.set_input_ready(false);
        match self.link.connect_input() {
            Ok(connected) => self.input = Some(connected),
            Err(error) => {
                self.message(format!("{error}; trying again in {} s", RETRY.as_secs()));
                self.input_retry = Some(Instant::now() + RETRY);
            }
        }
    }

    fn pump_input(&mut self) {
        let Some((_, sender)) = &mut self.input else {
            return;
        };
        sender.pump();
        let ready = sender.is_ready();
        if let Some(ended) = sender.ended().map(str::to_owned) {
            if let Some((session, _)) = self.input.take() {
                let _ = self.link.end_input(&session);
            }
            self.set_input_ready(false);
            self.message(format!("{ended}; connecting again in {} s", RETRY.as_secs()));
            self.input_retry = Some(Instant::now() + RETRY);
            return;
        }
        self.set_input_ready(ready);
    }

    fn send_input(&mut self, input: SessionInput) {
        let Some((_, sender)) = &mut self.input else {
            return;
        };
        match input {
            SessionInput::Motion { x, y } => sender.motion_absolute(x, y),
            SessionInput::Button { code, pressed } => sender.button(code, pressed),
            SessionInput::Scroll { dx, dy } => sender.scroll(dx, dy),
            SessionInput::ScrollDiscrete { dx, dy } => sender.scroll_discrete(dx, dy),
            SessionInput::ScrollStop => sender.scroll_stop(true, true),
            SessionInput::Key { code, pressed } => sender.key(code, pressed),
            SessionInput::TouchDown { x, y } => sender.touch_down(0, x, y),
            SessionInput::TouchMotion { x, y } => sender.touch_motion(0, x, y),
            SessionInput::TouchUp => sender.touch_up(0),
        };
    }

    fn set_input_ready(&mut self, ready: bool) {
        if ready != self.input_ready {
            self.input_ready = ready;
            self.send(Update::InputReady(ready));
        }
    }

    fn refresh_plugins(&mut self) {
        match self.link.plugins() {
            Ok(rows) => self.send(Update::Plugins(rows)),
            Err(error) => self.message(error.to_string()),
        }
    }

    /// Reads the plugin list every [`PLUGIN_POLL`] while a switch or a reload is being applied.
    fn watch_plugins(&mut self) {
        let Some(until) = self.plugin_watch else {
            return;
        };
        let now = Instant::now();
        if now >= until {
            self.plugin_watch = None;
        }
        if now >= self.next_plugin_poll {
            self.next_plugin_poll = now + PLUGIN_POLL;
            if let Ok(rows) = self.link.plugins() {
                self.send(Update::Plugins(rows));
            }
        }
    }

    /// Reads the session's configuration and plugins for the stats overlay while it is shown, and sends them when they
    /// changed.
    fn watch_status(&mut self) {
        if !self.status_shown {
            return;
        }
        if let Some(status) = self.status.poll(&mut self.link, Instant::now()) {
            self.send(Update::Status(status));
        }
    }

    fn message(&self, text: String) {
        self.send(Update::Message(text));
    }

    fn send(&self, update: Update) {
        if self.updates.send(update).is_ok() {
            self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// Ends every cast and the EIS connection, so the session drops their grants.
    fn shut_down(&mut self) {
        for (_, cast) in std::mem::take(&mut self.casts) {
            let _ = self.link.end_cast(&cast.session);
        }
        if let Some((session, _)) = self.input.take() {
            let _ = self.link.end_input(&session);
        }
    }
}
