//! The session thread: the one owner of the IPC link.
//!
//! Every [`DevkitLink`] call blocks until the session answers, so none runs on the window's thread. The window sends
//! [`SessionCommand`]s (actions) and reads [`Update`]s; the thread follows the session's outputs and plugins, and while
//! the stats overlay is shown reads the session's configuration and plugins once a [`gnoblin_devkit::status::POLL`] and
//! sends them when they changed ([`StatusWatch`]). The outputs' frames and the window's input do not pass through here:
//! they go over the devkit link ([`gnoblin_devkit::display`]).
//!
//! The thread outlives one session: the window makes it let go of its session before a restart stops it
//! ([`SessionWorker::detach`]) and hands it the next one ([`SessionWorker::attach`]), and a session whose connection
//! breaks leaves it waiting for the next.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use gnoblin_client::wire::PluginRow;
use gnoblin_devkit::link::{DevkitLink, DevkitOutput, screenshot_path};
use gnoblin_devkit::status::{SessionStatus, StatusWatch};

/// How long one turn waits for a command before it looks at the session again: what an output change made with
/// `gnoblinctl` takes to reach the window at most, and the thread's only wake-up while nothing happens.
const TURN: Duration = Duration::from_millis(50);

/// How long the plugin list is read again after a switch, waiting for the session to apply it: as long as the window
/// waits before it fails the switch.
const PLUGIN_WATCH: Duration = gnoblin_devkit::switches::APPLY_TIMEOUT;

/// How often the plugin list is read while it is watched.
const PLUGIN_POLL: Duration = Duration::from_millis(250);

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
    /// The plugin list, as the session reports it.
    Plugins(Vec<PluginRow>),
    /// The switch of plugin `name` to `enabled` was written to `config.kdl`, or why it was not.
    PluginWritten {
        name: String,
        enabled: bool,
        result: Result<(), String>,
    },
    /// A line for the status bar (and the log).
    Message(String),
    /// The session's configuration and plugins changed, as the stats overlay shows them.
    Status(SessionStatus),
    /// The connection to the session broke. The thread waits for another session ([`SessionWorker::attach`]).
    Ended(String),
}

/// A change of the session the thread serves.
enum LinkChange {
    /// Let go of the session, then answer on the sender; the thread waits for the next.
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
    /// Starts the thread on `link`; `updates` reaches the window, which `ctx` repaints after each update.
    pub fn spawn(link: DevkitLink, ctx: egui::Context, updates: Sender<Update>) -> std::io::Result<Self> {
        let (commands, received) = std::sync::mpsc::channel();
        let (links, changes) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("devkit-session".to_owned())
            .spawn(move || {
                let mut state = SessionThread {
                    link,
                    ctx,
                    updates,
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

    /// Makes the thread let go of its session before the session is stopped, and waits up to [`DETACH_PATIENCE`] for
    /// it; answers whether it did.
    pub fn detach(&self) -> bool {
        let (ack, done) = std::sync::mpsc::channel();
        self.links
            .as_ref()
            .is_some_and(|links| links.send(LinkChange::Detach(ack)).is_ok())
            && done.recv_timeout(DETACH_PATIENCE).is_ok()
    }

    /// Makes the thread serve the session `link` is connected to: its outputs and plugin list start over. Commands
    /// queued for the session it let go of are dropped.
    pub fn attach(&self, link: DevkitLink) -> bool {
        self.links
            .as_ref()
            .is_some_and(|links| links.send(LinkChange::Attach(Box::new(link))).is_ok())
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
        // Every sender gone ends the thread's loop.
        self.commands = None;
        self.links = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct SessionThread {
    link: DevkitLink,
    ctx: egui::Context,
    updates: Sender<Update>,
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
            match self.serve(commands, links) {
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
        self.outputs.clear();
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
                Ok(false) => {}
                Err(error) => {
                    self.send(Update::Ended(error.to_string()));
                    return Served::Detached(None);
                }
            }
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
                let Some(object) = self.object_of(number) else {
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
                let Some(object) = self.object_of(number) else {
                    return;
                };
                if let Err(error) = self.link.resize_output(object, width, height, scale_percent) {
                    self.message(error.to_string());
                }
            }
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

    /// The object of output `number`.
    fn object_of(&self, number: u64) -> Option<gnoblin_model::ObjectId> {
        self.outputs
            .iter()
            .find(|output| output.number == number)
            .map(|output| output.object)
    }

    /// Tells the window the session's outputs when they changed.
    fn reconcile(&mut self) {
        let outputs = self.link.outputs();
        if outputs != self.outputs {
            self.outputs.clone_from(&outputs);
            self.send(Update::Outputs(outputs));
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
}
