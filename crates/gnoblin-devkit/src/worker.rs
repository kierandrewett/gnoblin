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

use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use gnoblin_client::wire::PluginRow;
use gnoblin_devkit::chords::{self, Shortcut};
use gnoblin_devkit::link::{DevkitLink, DevkitOutput, SessionFigures, screenshot_path};
use gnoblin_devkit::status::{SessionStatus, StatusWatch};

/// The longest one wait lasts when nothing is due: the thread sleeps until the session sends something or the window
/// sends a command ([`Wake`]), so this only bounds a wait the kernel would otherwise cut itself.
const IDLE_WAIT: Duration = Duration::from_secs(3600);

/// How long one wait lasts at most on a link with no descriptor to wait on, which then has to be looked at again.
const NO_FD_TURN: Duration = Duration::from_millis(50);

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
    /// Read the session's `shortcuts` block, for the *Send keys* menu.
    ReadShortcuts,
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
    /// The entries of the session's `shortcuts` block.
    Shortcuts(Vec<Shortcut>),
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
    /// What the session says of the focused window, its counts, the plugin thread and the seat changed, as the stats
    /// overlay shows them.
    Figures(Box<SessionFigures>),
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
    wake: Wake,
    thread: Option<JoinHandle<()>>,
}

/// An eventfd the window writes after it queues a command or a link change, so the session thread, which waits on it
/// and the session's socket together, wakes for that and for nothing else.
#[derive(Clone)]
struct Wake(Arc<OwnedFd>);

impl Wake {
    fn new() -> std::io::Result<Self> {
        let fd = rustix::event::eventfd(
            0,
            rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
        )?;
        Ok(Self(Arc::new(fd)))
    }

    /// Makes the descriptor readable until [`Wake::clear`].
    fn ring(&self) {
        // A counter at its maximum is already readable, which is all a failed write could mean.
        let _ = rustix::io::write(&*self.0, &1u64.to_ne_bytes());
    }

    /// Makes the descriptor quiet again.
    fn clear(&self) {
        let mut count = [0u8; 8];
        let _ = rustix::io::read(&*self.0, &mut count);
    }
}

impl SessionWorker {
    /// Starts the thread on `link`; `updates` reaches the window, which `ctx` repaints after each update.
    pub fn spawn(link: DevkitLink, ctx: egui::Context, updates: Sender<Update>) -> std::io::Result<Self> {
        let (commands, received) = std::sync::mpsc::channel();
        let (links, changes) = std::sync::mpsc::channel();
        let wake = Wake::new()?;
        let waits_on = wake.clone();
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
                    figures: None,
                };
                state.run(&received, &changes, &waits_on);
            })?;
        Ok(Self {
            commands: Some(commands),
            links: Some(links),
            wake,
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
            && {
                self.wake.ring();
                done.recv_timeout(DETACH_PATIENCE).is_ok()
            }
    }

    /// Makes the thread serve the session `link` is connected to: its outputs and plugin list start over. Commands
    /// queued for the session it let go of are dropped.
    pub fn attach(&self, link: DevkitLink) -> bool {
        let sent = self
            .links
            .as_ref()
            .is_some_and(|links| links.send(LinkChange::Attach(Box::new(link))).is_ok());
        self.wake.ring();
        sent
    }

    /// Queues `command`; answers whether the thread still runs.
    pub fn send(&self, command: SessionCommand) -> bool {
        let sent = self
            .commands
            .as_ref()
            .is_some_and(|commands| commands.send(command).is_ok());
        self.wake.ring();
        sent
    }
}

impl Drop for SessionWorker {
    fn drop(&mut self) {
        // Every sender gone ends the thread's loop.
        self.commands = None;
        self.links = None;
        self.wake.ring();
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
    /// The figures last sent, so a change is sent once; `None` for none yet.
    figures: Option<SessionFigures>,
}

/// Why the thread stopped serving its session.
enum Served {
    /// The window is gone: the thread ends.
    Quit,
    /// The window asked it to let go (answer on the sender once it has), or the session ended (`None`).
    Detached(Option<Sender<()>>),
}

impl SessionThread {
    fn run(&mut self, commands: &Receiver<SessionCommand>, links: &Receiver<LinkChange>, wake: &Wake) {
        loop {
            match self.serve(commands, links, wake) {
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
        self.figures = None;
    }

    /// Serves the session until the window is gone, asks to let go, or the session ends.
    /// Between turns it sleeps until the session sends something, the window rings `wake`, or a read is due.
    fn serve(&mut self, commands: &Receiver<SessionCommand>, links: &Receiver<LinkChange>, wake: &Wake) -> Served {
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
            loop {
                match commands.try_recv() {
                    Ok(command) => self.handle(command),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Served::Quit,
                }
            }
            self.watch_plugins();
            self.watch_status();
            // Last before the wait: the requests above may have queued changes, which the socket would not signal.
            match self.link.pump() {
                Ok(true) => self.reconcile(),
                Ok(false) => {}
                Err(error) => {
                    self.send(Update::Ended(error.to_string()));
                    return Served::Detached(None);
                }
            }
            self.watch_figures();
            let now = Instant::now();
            let plugins_due = self.plugin_watch.map(|_| self.next_plugin_poll);
            let status_due = self.status_shown.then(|| self.status.due().unwrap_or(now));
            let wait = next_wait(now, plugins_due, status_due);
            let session = self.link.fd();
            let wait = if session.is_some() { wait } else { wait.min(NO_FD_TURN) };
            let mut fds = vec![wake.0.as_fd()];
            fds.extend(session);
            // A failed wait (a descriptor gone) is seen by the next pump or channel read.
            let _ = gnoblin_client::wait_readable(&fds, wait);
            wake.clear();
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
            SessionCommand::ReadShortcuts => {
                let shortcuts = chords::session_shortcuts(self.link.config());
                self.send(Update::Shortcuts(shortcuts));
            }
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
                if shown {
                    // Shown again: the figures are sent once more, whatever they were when it was hidden.
                    self.figures = None;
                } else {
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

    /// Sends the figures the stats overlay shows when they changed since the last send, while it is shown. The session
    /// publishes them as it changes, which wakes this thread, so the overlay follows them without a poll.
    fn watch_figures(&mut self) {
        if !self.status_shown {
            return;
        }
        let figures = self.link.figures();
        if self.figures.as_ref() != Some(&figures) {
            self.figures = Some(figures.clone());
            self.send(Update::Figures(Box::new(figures)));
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

/// How long the thread may sleep at `now`: until the plugin list or the overlay's status is next due to be read (when
/// they are watched), else until the session or the window has something.
fn next_wait(now: Instant, plugins_due: Option<Instant>, status_due: Option<Instant>) -> Duration {
    [plugins_due, status_due]
        .into_iter()
        .flatten()
        .map(|due| due.saturating_duration_since(now))
        .min()
        .unwrap_or(IDLE_WAIT)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{IDLE_WAIT, Wake, next_wait};

    #[test]
    fn nothing_watched_sleeps_until_woken() {
        assert_eq!(next_wait(Instant::now(), None, None), IDLE_WAIT);
    }

    #[test]
    fn the_wait_ends_when_the_first_read_is_due() {
        let now = Instant::now();
        let plugins = now + Duration::from_millis(250);
        let status = now + Duration::from_secs(1);
        assert_eq!(next_wait(now, Some(plugins), Some(status)), Duration::from_millis(250));
        assert_eq!(next_wait(now, None, Some(status)), Duration::from_secs(1));
        assert_eq!(
            next_wait(now, Some(now - Duration::from_millis(5)), None),
            Duration::ZERO
        );
    }

    #[test]
    fn a_rung_wake_ends_the_wait_once() {
        use std::os::fd::AsFd;
        let wake = Wake::new().expect("an eventfd");
        let quiet = |wake: &Wake| !gnoblin_client::wait_readable(&[wake.0.as_fd()], Duration::ZERO).expect("poll");
        assert!(quiet(&wake));
        wake.ring();
        wake.ring();
        let began = Instant::now();
        assert!(gnoblin_client::wait_readable(&[wake.0.as_fd()], Duration::from_secs(5)).expect("poll"));
        assert!(began.elapsed() < Duration::from_secs(1));
        wake.clear();
        assert!(quiet(&wake));
    }
}
