//! The devkit's windows: one per output of the session, and the session's log on request.
//!
//! The first output (the lowest number) is shown in eframe's root window; every other output gets a viewport of its own,
//! a real host window. The devkit draws each window's frame itself, after GNOME's (libadwaita's) windows: a 46-point
//! title bar with the title (`Gnoblin session (NESTED-1)`), a menu button that opens the session's actions, and the
//! minimise, maximise and close buttons; dragging the bar moves the window, a double click maximises it, and the edges
//! resize it. Below the bar is the output's stream and nothing else. Each output's window:
//!
//! - draws its output's newest cast frame as a texture at the output's logical size (one session logical pixel per host
//!   logical pixel), from the top-left corner of the area under the title bar;
//! - sends what the pointer does over that area to the session as absolute motion, buttons and scroll in the layout's
//!   coordinates, or as one touch point while *Emulate touch* is on; a click there gives the stream the focus, and while it
//!   has it (and the window has the host's), the host keyboard's evdev keys go to the session ([`crate::host`]);
//! - follows its size: when the area under the title bar stays a different size from the output's logical size for
//!   [`SETTLE`], the output is driven at that size (in pixels at the output's scale); when the output's size changes
//!   for another reason (the *Size* menu, `gnoblinctl`), the window is resized to fit it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2, ViewportId};
use gnoblin_client::wire::PluginRow;
use gnoblin_devkit::launch::{LOG_LINES, NestedSession};
use gnoblin_devkit::link::{DevkitLink, DevkitOutput};
use gnoblin_devkit::stream::{CastFrame, CastPixels, CastReceiver};

use crate::host::{HostFlags, HostInput};
use crate::worker::{SessionCommand, SessionInput, SessionWorker, Update};

/// The application id of the devkit's windows.
const APP_ID: &str = "gnoblin-devkit";

/// The height of the title bar, in points: libadwaita's header bar.
const TITLE_BAR: f32 = 46.0;

/// How far in from a window's edge a press resizes the window, in points.
const RESIZE_BAND: f32 = 6.0;

/// How far along an edge from a corner a press resizes from that corner, in points.
const RESIZE_CORNER: f32 = 16.0;

/// The side of a title bar button's hit area, in points; the window buttons draw a 24-point circle in it.
const BAR_BUTTON: f32 = 34.0;

/// The space between the title bar's buttons and its right edge, in points.
const BAR_PADDING: f32 = 6.0;

/// The smallest output the window drives, in logical pixels.
const MIN_LOGICAL: f32 = 64.0;

/// How long the area under the title bar must keep a new size before the output follows it.
const SETTLE: Duration = Duration::from_millis(300);

/// How long after the window was resized to fit its output a different size is not taken as the user's.
const FIT_GRACE: Duration = Duration::from_secs(1);

/// The sizes the *Size* menu offers, in pixels.
const SIZE_PRESETS: &[(u32, u32)] = &[
    (1024, 768),
    (1280, 800),
    (1366, 768),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
];

/// The scales the *Size* menu offers, in percent.
const SCALE_PRESETS: &[u32] = &[100, 125, 150, 175, 200];

/// The fixed texts of the title bar, the menu and the log window. Every one is drawn with [`super::fonts`]; the tests
/// check that those fonts have a glyph for each character.
mod label {
    pub const MENU_HINT: &str = "Session actions";
    pub const MINIMISE: &str = "Minimise";
    pub const MAXIMISE: &str = "Maximise";
    pub const RESTORE: &str = "Restore";
    pub const CLOSE: &str = "Close";
    pub const ADD_OUTPUT: &str = "Add output";
    pub const ADD_OUTPUT_HINT: &str = "A new virtual output the size of this one, in a window of its own";
    pub const REMOVE_OUTPUT: &str = "Remove output";
    pub const REMOVE_OUTPUT_DISABLED: &str = "The session's last output stays; close the window to quit";
    pub const SIZE: &str = "Size";
    pub const GRAB_INPUT: &str = "Grab input";
    pub const GRAB_INPUT_HINT: &str =
        "Keep the desktop's shortcuts (Super, Alt+Tab) for the session while this window has the keyboard";
    pub const GRAB_INPUT_DISABLED: &str = "The desktop does not offer zwp_keyboard_shortcuts_inhibit_manager_v1";
    pub const EMULATE_TOUCH: &str = "Emulate touch";
    pub const EMULATE_TOUCH_HINT: &str = "The left button and the pointer's motion become one touch point";
    pub const COMMAND_HINT: &str = "Command to run in the session";
    pub const RUN: &str = "Run";
    pub const PLUGINS: &str = "Plugins";
    pub const RELOAD: &str = "Reload";
    pub const RELOAD_HINT: &str = "Reload the session's configuration";
    pub const SCREENSHOT: &str = "Screenshot";
    pub const SHOW_LOG: &str = "Show log";
    pub const LOG_TITLE: &str = "Gnoblin session log";
    pub const INPUT_READY: &str = "input ready";
    pub const INPUT_NOT_CONNECTED: &str = "input not connected";
    pub const SHORTCUTS_GRABBED: &str = "shortcuts grabbed";
    pub const SHORTCUTS_NOT_GRABBED: &str = "shortcuts not grabbed";
    pub const NO_PLUGINS: &str = "No plugins reported";
    pub const REFRESH: &str = "Refresh";
    pub const SESSION_TITLE: &str = "Gnoblin session";

    /// Every text above.
    #[cfg(test)]
    pub const ALL: &[&str] = &[
        MENU_HINT,
        MINIMISE,
        MAXIMISE,
        RESTORE,
        CLOSE,
        ADD_OUTPUT,
        ADD_OUTPUT_HINT,
        REMOVE_OUTPUT,
        REMOVE_OUTPUT_DISABLED,
        SIZE,
        GRAB_INPUT,
        GRAB_INPUT_HINT,
        GRAB_INPUT_DISABLED,
        EMULATE_TOUCH,
        EMULATE_TOUCH_HINT,
        COMMAND_HINT,
        RUN,
        PLUGINS,
        RELOAD,
        RELOAD_HINT,
        SCREENSHOT,
        SHOW_LOG,
        LOG_TITLE,
        INPUT_READY,
        INPUT_NOT_CONNECTED,
        SHORTCUTS_GRABBED,
        SHORTCUTS_NOT_GRABBED,
        NO_PLUGINS,
        REFRESH,
        SESSION_TITLE,
    ];
}

/// The fonts the windows draw with: egui's bundled ones (Ubuntu Light, Hack and the emoji fonts, Latin and Cyrillic).
/// eframe is built with `default_fonts`; without it egui has no font and every text is drawn as empty boxes.
fn fonts() -> egui::FontDefinitions {
    egui::FontDefinitions::default()
}

/// A size in the *Size* menu.
fn size_label(width: u32, height: u32) -> String {
    format!("{width} × {height}")
}

/// A scale in the *Size* menu.
fn scale_label(scale: u32) -> String {
    format!("Scale {scale} %")
}

/// The evdev codes of the pointer buttons egui reports.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

/// A wheel detent, in the 120ths EI's discrete scroll counts.
const DETENT: f32 = 120.0;

/// Opens the first window and runs until it is closed. The session is ended (when the devkit started it) as the
/// windows go.
pub fn run(session: NestedSession, link: DevkitLink, first: &DevkitOutput) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title(first))
            .with_app_id(APP_ID)
            .with_decorations(false)
            .with_inner_size(initial_size(first))
            .with_min_inner_size(Vec2::new(MIN_LOGICAL * 4.0, MIN_LOGICAL * 2.0 + TITLE_BAR)),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        APP_ID,
        options,
        Box::new(move |creation| Ok(Box::new(Devkit::new(creation, session, link)?))),
    )
    .map_err(|error| format!("the window could not be opened: {error}"))
}

/// The title of an output's window.
fn title(output: &DevkitOutput) -> String {
    title_for(&output.connector)
}

/// The title of the window of the output with this connector name.
fn title_for(connector: &str) -> String {
    format!("Gnoblin session ({connector})")
}

/// The size a new window opens at: the output's logical size and room for the title bar.
fn initial_size(output: &DevkitOutput) -> Vec2 {
    Vec2::new(
        logical(output.width).max(MIN_LOGICAL * 4.0),
        logical(output.height).max(MIN_LOGICAL) + TITLE_BAR,
    )
}

/// A logical size as points. Output sides are at most 8192, which an `f32` holds exactly.
#[allow(clippy::cast_precision_loss)]
fn logical(side: u32) -> f32 {
    side as f32
}

/// One output's cast as the window shows it.
struct CastView {
    receiver: Arc<CastReceiver>,
    texture: Option<TextureHandle>,
}

/// What one output's window keeps between frames.
struct OutputWindow {
    /// The size the window opens at; kept so the viewport's builder does not change.
    initial: Vec2,
    /// The output's logical size when the window last looked.
    last_logical: (u32, u32),
    /// A size the area under the title bar has had since an instant, which the output does not have yet.
    mismatch: Option<((u32, u32), Instant)>,
    /// The logical size the output was last asked for.
    requested: Option<(u32, u32)>,
    /// Until when a size different from the output's is the window still fitting it.
    fit_until: Option<Instant>,
    /// The buttons pressed over the stream and not released yet, as evdev codes.
    buttons: BTreeSet<u32>,
    /// Whether the emulated touch point is down.
    touching: bool,
}

impl OutputWindow {
    fn new(output: &DevkitOutput) -> Self {
        Self {
            initial: initial_size(output),
            last_logical: (0, 0),
            mismatch: None,
            requested: None,
            fit_until: None,
            buttons: BTreeSet::new(),
            touching: false,
        }
    }
}

/// The devkit application: the session, its thread, and the windows.
struct Devkit {
    session: NestedSession,
    worker: Option<SessionWorker>,
    host: Option<HostInput>,
    flags: Arc<HostFlags>,
    updates: Receiver<Update>,
    outputs: Vec<DevkitOutput>,
    streams: BTreeMap<u64, CastView>,
    windows: BTreeMap<u64, OutputWindow>,
    plugins: Vec<PluginRow>,
    input_ready: bool,
    touch: bool,
    grab: bool,
    status: String,
    ended: Option<String>,
    command_line: String,
    /// Whether the log window is open.
    show_log: bool,
    log: VecDeque<String>,
    log_seen: u64,
    root_title: String,
}

impl Devkit {
    fn new(creation: &eframe::CreationContext<'_>, session: NestedSession, link: DevkitLink) -> Result<Self, String> {
        let ctx = creation.egui_ctx.clone();
        ctx.set_fonts(fonts());
        // Ctrl with + and - belong to the session while the stream has the keyboard; the menu does not zoom.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let outputs = link.outputs();
        let (updates_in, updates) = std::sync::mpsc::channel();
        let worker = SessionWorker::spawn(link, ctx, updates_in)
            .map_err(|error| format!("the session thread could not start: {error}"))?;
        let flags = Arc::new(HostFlags::default());
        let mut status = String::new();
        let host = match worker.sender() {
            Some(commands) => match HostInput::start(creation, Arc::clone(&flags), commands) {
                Ok(host) => Some(host),
                Err(reason) => {
                    status = format!("keys cannot be sent to the session: {reason}");
                    None
                }
            },
            None => None,
        };
        let root_title = outputs.first().map(title).unwrap_or_default();
        Ok(Self {
            session,
            worker: Some(worker),
            host,
            flags,
            updates,
            outputs,
            streams: BTreeMap::new(),
            windows: BTreeMap::new(),
            plugins: Vec::new(),
            input_ready: false,
            touch: false,
            grab: false,
            status,
            ended: None,
            command_line: String::new(),
            show_log: false,
            log: VecDeque::new(),
            log_seen: 0,
            root_title,
        })
    }

    fn send(&self, command: SessionCommand) {
        if let Some(worker) = &self.worker {
            worker.send(command);
        }
    }

    /// Takes what the session thread sent and the log's new lines.
    fn drain(&mut self) {
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Outputs(outputs) => {
                    self.streams
                        .retain(|number, _| outputs.iter().any(|output| output.number == *number));
                    self.windows
                        .retain(|number, _| outputs.iter().any(|output| output.number == *number));
                    self.outputs = outputs;
                }
                Update::Cast { number, receiver } => {
                    // The texture stays until the new stream's first frame replaces it.
                    let texture = self.streams.remove(&number).and_then(|stream| stream.texture);
                    self.streams.insert(number, CastView { receiver, texture });
                }
                Update::Plugins(rows) => self.plugins = rows,
                Update::InputReady(ready) => self.input_ready = ready,
                Update::Message(text) => {
                    self.session.log().push(format!("[devkit] {text}"));
                    self.status = text;
                }
                Update::Ended(reason) => {
                    self.session
                        .log()
                        .push(format!("[devkit] the session connection ended: {reason}"));
                    self.ended = Some(reason);
                    self.worker = None;
                }
            }
        }
        let (lines, total) = self.session.log().since(self.log_seen);
        self.log_seen = total;
        for line in lines {
            if self.log.len() == LOG_LINES {
                self.log.pop_front();
            }
            self.log.push_back(line);
        }
    }

    /// One output's window: the title bar with the session's menu, and the stream. Answers whether the stream has the
    /// keyboard.
    fn window(&mut self, ui: &mut egui::Ui, viewport: ViewportId, number: u64) -> bool {
        let Some(output) = self.outputs.iter().find(|output| output.number == number).cloned() else {
            return false;
        };
        if viewport != ViewportId::ROOT && ui.input(|input| input.viewport().close_requested()) {
            self.send(SessionCommand::RemoveOutput(number));
        }
        let frame = resize_frame(ui);
        let subtitle = self
            .ended
            .as_ref()
            .map(|reason| format!("session gone: {reason}"))
            .or_else(|| self.streams.get(&number).and_then(|stream| stream.receiver.failure()));
        let menu = egui::Panel::top(("title-bar", number))
            .exact_size(TITLE_BAR)
            .frame(egui::Frame::NONE)
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| {
                title_bar(ui, &title(&output), subtitle.as_deref(), frame, true)
            })
            .inner;
        if let Some(button) = menu {
            if button.clicked() {
                self.send(SessionCommand::RefreshPlugins);
            }
            egui::Popup::menu(&button)
                .align(egui::RectAlign::BOTTOM_END)
                .gap(4.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| self.menu(ui, &output));
        }
        let keyboard = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::BLACK))
            .show(ui, |ui| self.stream_view(ui, viewport, &output, frame))
            .inner;
        resize_edges(ui, frame);
        keyboard
    }

    /// The log window's contents.
    fn log_window(&mut self, ui: &mut egui::Ui) {
        if ui.input(|input| input.viewport().close_requested()) {
            self.show_log = false;
        }
        let frame = resize_frame(ui);
        egui::Panel::top("log-title-bar")
            .exact_size(TITLE_BAR)
            .frame(egui::Frame::NONE)
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| title_bar(ui, label::LOG_TITLE, None, frame, false));
        egui::CentralPanel::default().show(ui, |ui| self.log_view(ui));
        resize_edges(ui, frame);
    }

    /// The menu the title bar's menu button opens: the session's actions, then the output's and the input's state.
    fn menu(&mut self, ui: &mut egui::Ui, output: &DevkitOutput) {
        ui.set_min_width(280.0);
        let number = output.number;
        let pixels = output.pixels().unwrap_or((output.width, output.height));
        let scale_percent = output.scale_percent();
        if ui
            .button(label::ADD_OUTPUT)
            .on_hover_text(label::ADD_OUTPUT_HINT)
            .clicked()
        {
            self.send(SessionCommand::AddOutput {
                width: pixels.0,
                height: pixels.1,
                scale_percent,
            });
            ui.close();
        }
        let removable = self.outputs.len() > 1;
        if ui
            .add_enabled(removable, egui::Button::new(label::REMOVE_OUTPUT))
            .on_disabled_hover_text(label::REMOVE_OUTPUT_DISABLED)
            .clicked()
        {
            self.send(SessionCommand::RemoveOutput(number));
            ui.close();
        }
        ui.menu_button(label::SIZE, |ui| {
            for &(width, height) in SIZE_PRESETS {
                if ui.radio(pixels == (width, height), size_label(width, height)).clicked() {
                    self.send(SessionCommand::Resize {
                        number,
                        width,
                        height,
                        scale_percent,
                    });
                    ui.close();
                }
            }
            ui.separator();
            for &scale in SCALE_PRESETS {
                if ui.radio(scale_percent == scale, scale_label(scale)).clicked() {
                    // The same logical size at the new scale, so the window keeps its size.
                    let at = |side: u32| scaled(side, scale);
                    self.send(SessionCommand::Resize {
                        number,
                        width: at(output.width),
                        height: at(output.height),
                        scale_percent: scale,
                    });
                    ui.close();
                }
            }
        });
        ui.separator();
        let can_grab = self.flags.can_grab.load(Ordering::Relaxed);
        let mut grab = self.grab;
        let grabbed = ui
            .add_enabled(can_grab, egui::Checkbox::new(&mut grab, label::GRAB_INPUT))
            .on_hover_text(label::GRAB_INPUT_HINT)
            .on_disabled_hover_text(label::GRAB_INPUT_DISABLED);
        if grabbed.changed() {
            self.grab = grab;
            self.flags.grab.store(grab, Ordering::Relaxed);
        }
        ui.checkbox(&mut self.touch, label::EMULATE_TOUCH)
            .on_hover_text(label::EMULATE_TOUCH_HINT);
        ui.separator();
        let run = ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.command_line)
                    .hint_text(label::COMMAND_HINT)
                    .desired_width(220.0),
            );
            let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.button(label::RUN).clicked() || entered
        });
        if run.inner {
            self.launch();
            ui.close();
        }
        ui.separator();
        ui.menu_button(label::PLUGINS, |ui| self.plugin_menu(ui));
        if ui.button(label::RELOAD).on_hover_text(label::RELOAD_HINT).clicked() {
            self.send(SessionCommand::Reload);
            ui.close();
        }
        if ui.button(label::SCREENSHOT).clicked() {
            self.send(SessionCommand::Screenshot);
            ui.close();
        }
        ui.checkbox(&mut self.show_log, label::SHOW_LOG);
        ui.separator();
        let weak = ui.visuals().weak_text_color();
        ui.colored_label(
            weak,
            format!(
                "{}  {} px  scale {:.2}  {} × {} at {}, {}",
                output.connector, output.mode, output.scale, output.width, output.height, output.x, output.y
            ),
        );
        ui.colored_label(
            weak,
            if self.input_ready {
                label::INPUT_READY
            } else {
                label::INPUT_NOT_CONNECTED
            },
        );
        if self.grab {
            ui.colored_label(
                weak,
                if self.flags.grab_active.load(Ordering::Relaxed) {
                    label::SHORTCUTS_GRABBED
                } else {
                    label::SHORTCUTS_NOT_GRABBED
                },
            );
        }
        if let Some(failure) = self.streams.get(&number).and_then(|stream| stream.receiver.failure()) {
            ui.colored_label(ui.visuals().warn_fg_color, failure);
        }
        if let Some(reason) = &self.ended {
            ui.colored_label(ui.visuals().error_fg_color, format!("session gone: {reason}"));
        } else if !self.status.is_empty() {
            ui.label(&self.status);
        }
    }

    fn plugin_menu(&mut self, ui: &mut egui::Ui) {
        if self.plugins.is_empty() {
            ui.label(label::NO_PLUGINS);
        }
        let mut switched = None;
        for row in &self.plugins {
            let mut on = row.state != "disabled";
            let label = format!("{} ({})", row.name, row.state);
            let response = ui.checkbox(&mut on, label);
            let response = if row.error.is_empty() {
                response
            } else {
                response.on_hover_text(&row.error)
            };
            if response.changed() {
                switched = Some((row.name.clone(), on));
            }
        }
        if let Some((name, enabled)) = switched {
            self.send(SessionCommand::SetPlugin { name, enabled });
        }
        ui.separator();
        if ui.button(label::REFRESH).clicked() {
            self.send(SessionCommand::RefreshPlugins);
        }
    }

    fn log_view(&self, ui: &mut egui::Ui) {
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show_rows(ui, row_height, self.log.len(), |ui, rows| {
                for line in self.log.range(rows) {
                    ui.monospace(line);
                }
            });
    }

    /// The stream area: the newest frame, the window's size, and the pointer's input. `frame` is the window's rectangle
    /// while its edges resize it; a press there is not the session's. Answers whether the stream has the keyboard.
    fn stream_view(
        &mut self,
        ui: &mut egui::Ui,
        viewport: ViewportId,
        output: &DevkitOutput,
        frame: Option<Rect>,
    ) -> bool {
        let number = output.number;
        let area = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(area, Sense::click_and_drag());
        let image = Rect::from_min_size(area.min, Vec2::new(logical(output.width), logical(output.height)));
        let painter = ui.painter_at(area);
        match self.streams.get_mut(&number) {
            Some(stream) => {
                if let Some(frame) = stream.receiver.take_frame() {
                    let picture = frame_image(&frame);
                    match &mut stream.texture {
                        Some(texture) => texture.set(picture, TextureOptions::LINEAR),
                        None => {
                            stream.texture = Some(ui.ctx().load_texture(
                                format!("output-{number}"),
                                picture,
                                TextureOptions::LINEAR,
                            ));
                        }
                    }
                }
                match &stream.texture {
                    Some(texture) => {
                        painter.image(
                            texture.id(),
                            image,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    None => waiting(&painter, area, "Waiting for the output's first frame"),
                }
            }
            None => waiting(&painter, area, "Starting the output's screen cast"),
        }
        self.follow_size(ui.ctx(), viewport, output, area.size());
        self.forward_pointer(ui, output, image, &response, frame);
        response.has_focus() && ui.input(|input| input.viewport().focused.unwrap_or(false))
    }

    /// Drives the output at the size of the area under the title bar once it settled, and fits the window to an output
    /// whose size changed for another reason.
    fn follow_size(&mut self, ctx: &egui::Context, viewport: ViewportId, output: &DevkitOutput, area: Vec2) {
        let now = Instant::now();
        let inner = ctx.input_for(viewport, |input| input.viewport().inner_rect);
        let window = self
            .windows
            .entry(output.number)
            .or_insert_with(|| OutputWindow::new(output));
        let current = (output.width, output.height);
        let matches =
            |size: (u32, u32)| (area.x - logical(size.0)).abs() < 1.0 && (area.y - logical(size.1)).abs() < 1.0;
        if window.last_logical != current {
            window.last_logical = current;
            if window.requested == Some(current) || matches(current) {
                window.requested = None;
            } else if let Some(inner) = inner {
                let fit = inner.size() + Vec2::new(logical(current.0), logical(current.1)) - area;
                ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::InnerSize(fit));
                window.fit_until = Some(now + FIT_GRACE);
                window.mismatch = None;
            }
        }
        if window.fit_until.is_some_and(|until| now < until) || matches(current) {
            window.mismatch = None;
            return;
        }
        let wanted = (side(area.x), side(area.y));
        if window.requested == Some(wanted) {
            return;
        }
        match window.mismatch {
            Some((size, since)) if size == wanted => {
                if now.duration_since(since) >= SETTLE {
                    window.mismatch = None;
                    window.requested = Some(wanted);
                    let scale_percent = output.scale_percent();
                    self.send(SessionCommand::Resize {
                        number: output.number,
                        width: scaled(wanted.0, scale_percent),
                        height: scaled(wanted.1, scale_percent),
                        scale_percent,
                    });
                } else {
                    ctx.request_repaint_after_for(SETTLE, ViewportId::ROOT);
                }
            }
            _ => {
                window.mismatch = Some((wanted, now));
                ctx.request_repaint_after_for(SETTLE, ViewportId::ROOT);
            }
        }
    }

    /// Sends what the pointer did over the stream this frame. A press over the menu or on a resizing edge stays the
    /// devkit's.
    fn forward_pointer(
        &mut self,
        ui: &egui::Ui,
        output: &DevkitOutput,
        image: Rect,
        response: &egui::Response,
        frame: Option<Rect>,
    ) {
        let events = ui.input(|input| input.events.clone());
        let hovered = response.hovered();
        let touch = self.touch;
        let mut sent = Vec::new();
        let window = self
            .windows
            .entry(output.number)
            .or_insert_with(|| OutputWindow::new(output));
        let place = |pos: Pos2| -> (f64, f64) {
            let clamped = image.clamp(pos);
            let local = clamped - image.min;
            let max_x = f64::from(output.width.saturating_sub(1));
            let max_y = f64::from(output.height.saturating_sub(1));
            (
                output.x as f64 + f64::from(local.x).min(max_x),
                output.y as f64 + f64::from(local.y).min(max_y),
            )
        };
        for event in events {
            match event {
                egui::Event::PointerMoved(pos) => {
                    let captured = !window.buttons.is_empty() || window.touching;
                    if !image.contains(pos) && !captured {
                        continue;
                    }
                    let (x, y) = place(pos);
                    if touch && window.touching {
                        sent.push(SessionInput::TouchMotion { x, y });
                    } else if !touch {
                        sent.push(SessionInput::Motion { x, y });
                    }
                }
                egui::Event::PointerButton {
                    pos, button, pressed, ..
                } => {
                    let code = button_code(button);
                    let (x, y) = place(pos);
                    if pressed {
                        let on_edge = frame.is_some_and(|frame| edge_at(frame, pos).is_some());
                        if !image.contains(pos) || !hovered || on_edge {
                            continue;
                        }
                        response.request_focus();
                        if touch && button == egui::PointerButton::Primary {
                            window.touching = true;
                            sent.push(SessionInput::TouchDown { x, y });
                        } else if window.buttons.insert(code) {
                            sent.push(SessionInput::Motion { x, y });
                            sent.push(SessionInput::Button { code, pressed: true });
                        }
                    } else if window.touching && button == egui::PointerButton::Primary {
                        window.touching = false;
                        sent.push(SessionInput::TouchUp);
                    } else if window.buttons.remove(&code) {
                        sent.push(SessionInput::Motion { x, y });
                        sent.push(SessionInput::Button { code, pressed: false });
                    }
                }
                egui::Event::MouseWheel { unit, delta, phase, .. } if hovered => {
                    // egui's delta moves the content; the session's scroll moves the view, the other way.
                    match unit {
                        egui::MouseWheelUnit::Line => sent.push(SessionInput::ScrollDiscrete {
                            dx: detents(-delta.x),
                            dy: detents(-delta.y),
                        }),
                        egui::MouseWheelUnit::Point => sent.push(SessionInput::Scroll {
                            dx: f64::from(-delta.x),
                            dy: f64::from(-delta.y),
                        }),
                        egui::MouseWheelUnit::Page => sent.push(SessionInput::Scroll {
                            dx: f64::from(-delta.x * image.width()),
                            dy: f64::from(-delta.y * image.height()),
                        }),
                    }
                    if phase == egui::TouchPhase::End {
                        sent.push(SessionInput::ScrollStop);
                    }
                }
                _ => {}
            }
        }
        if response.has_focus() {
            // Tab, the arrows and Escape belong to the session while the stream has the keyboard.
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        }
        for input in sent {
            self.send(SessionCommand::Input(input));
        }
    }

    fn launch(&mut self) {
        let line = self.command_line.trim().to_owned();
        if line.is_empty() {
            return;
        }
        self.status = match self.session.launch(&line) {
            Ok(pid) => format!("launched `{line}` (pid {pid})"),
            Err(error) => format!("`{line}` could not be run: {error}"),
        };
    }
}

impl eframe::App for Devkit {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain();
        let ctx = ui.ctx().clone();
        let numbers: Vec<u64> = self.outputs.iter().map(|output| output.number).collect();
        let Some((&root, others)) = numbers.split_first() else {
            let frame = resize_frame(ui);
            egui::Panel::top("title-bar")
                .exact_size(TITLE_BAR)
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .resizable(false)
                .show(ui, |ui| title_bar(ui, label::SESSION_TITLE, None, frame, false));
            egui::CentralPanel::default().show(ui, |ui| {
                ui.label(self.ended.as_deref().unwrap_or("The session has no output"));
            });
            resize_edges(ui, frame);
            return;
        };
        if let Some(output) = self.outputs.first() {
            let wanted = title(output);
            if wanted != self.root_title {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Title(wanted.clone()));
                self.root_title = wanted;
            }
        }
        let mut keyboard = self.window(ui, ViewportId::ROOT, root);
        for &number in others {
            let Some(output) = self.outputs.iter().find(|output| output.number == number).cloned() else {
                continue;
            };
            let initial = self
                .windows
                .entry(number)
                .or_insert_with(|| OutputWindow::new(&output))
                .initial;
            let viewport = ViewportId::from_hash_of(("gnoblin-devkit-output", number));
            let builder = egui::ViewportBuilder::default()
                .with_title(title(&output))
                .with_app_id(APP_ID)
                .with_decorations(false)
                .with_inner_size(initial);
            keyboard |= ctx.show_viewport_immediate(viewport, builder, |ui, _| self.window(ui, viewport, number));
        }
        if self.show_log {
            let builder = egui::ViewportBuilder::default()
                .with_title(label::LOG_TITLE)
                .with_app_id(APP_ID)
                .with_decorations(false)
                .with_inner_size(Vec2::new(720.0, 360.0))
                .with_min_inner_size(Vec2::new(MIN_LOGICAL * 4.0, MIN_LOGICAL * 2.0 + TITLE_BAR));
            ctx.show_viewport_immediate(ViewportId::from_hash_of("gnoblin-devkit-log"), builder, |ui, _| {
                self.log_window(ui)
            });
        }
        self.flags.forward.store(keyboard, Ordering::Relaxed);
    }
}

impl Drop for Devkit {
    fn drop(&mut self) {
        // The key reader first (it uses winit's display and holds a sender to the session thread), then the session
        // thread (it ends the casts and the input grant), then, as the fields drop, the session.
        self.host = None;
        self.worker = None;
    }
}

/// The colours of libadwaita's header bar, dark or light.
struct Palette {
    bar: Color32,
    /// The bar of a window without the keyboard focus.
    backdrop: Color32,
    fg: Color32,
    /// The line under the bar.
    shade: Color32,
}

impl Palette {
    fn of(dark: bool) -> Self {
        if dark {
            Self {
                bar: Color32::from_rgb(0x30, 0x30, 0x30),
                backdrop: Color32::from_rgb(0x24, 0x24, 0x24),
                fg: Color32::WHITE,
                shade: Color32::from_black_alpha(92),
            }
        } else {
            Self {
                bar: Color32::from_rgb(0xeb, 0xeb, 0xeb),
                backdrop: Color32::from_rgb(0xfa, 0xfa, 0xfa),
                fg: Color32::from_black_alpha(204),
                shade: Color32::from_black_alpha(18),
            }
        }
    }
}

/// The pictures on the title bar's buttons, drawn as lines after libadwaita's symbolic icons.
#[derive(Clone, Copy)]
enum Icon {
    Menu,
    Minimise,
    Maximise,
    Restore,
    Close,
}

/// A window's title bar, which fills `ui`: the title (and a second line under it, when given), the menu button when
/// `menu` is set, and the minimise, maximise and close buttons. Dragging the bar moves the window and a double click
/// maximises or restores it, except from a resizing edge of `frame`. Answers the menu button's response.
fn title_bar(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    frame: Option<Rect>,
    menu: bool,
) -> Option<egui::Response> {
    let bar = ui.max_rect();
    let ctx = ui.ctx().clone();
    let palette = Palette::of(ui.visuals().dark_mode);
    let (maximized, focused, press) = ui.input(|input| {
        let viewport = input.viewport();
        (
            viewport.maximized.unwrap_or(false),
            viewport.focused.unwrap_or(true),
            input.pointer.press_origin(),
        )
    });
    let painter = ui.painter().clone();
    painter.rect_filled(bar, 0.0, if focused { palette.bar } else { palette.backdrop });
    painter.hline(bar.x_range(), bar.max.y - 0.5, egui::Stroke::new(1.0, palette.shade));
    let drag = ui.interact(bar, ui.scope_id().with("title-bar-drag"), Sense::click_and_drag());
    let from_edge = press.is_some_and(|pos| frame.is_some_and(|frame| edge_at(frame, pos).is_some()));
    if !from_edge && drag.double_clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    } else if !from_edge && drag.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    // The buttons from the right: close, maximise, minimise, then the menu button after a gap.
    let slot = |index: f32| {
        Rect::from_center_size(
            Pos2::new(bar.max.x - BAR_PADDING - BAR_BUTTON * (index + 0.5), bar.center().y),
            Vec2::splat(BAR_BUTTON),
        )
    };
    if window_button(ui, slot(0.0), Icon::Close, &palette, label::CLOSE).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    let (icon, hint) = if maximized {
        (Icon::Restore, label::RESTORE)
    } else {
        (Icon::Maximise, label::MAXIMISE)
    };
    if window_button(ui, slot(1.0), icon, &palette, hint).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }
    if window_button(ui, slot(2.0), Icon::Minimise, &palette, label::MINIMISE).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }
    let menu = menu.then(|| {
        let rect = slot(3.0).translate(Vec2::new(-BAR_PADDING, 0.0));
        let response = ui.interact(rect, ui.scope_id().with("title-bar-menu"), Sense::click());
        let fill = if response.is_pointer_button_down_on() {
            palette.fg.gamma_multiply(0.16)
        } else if response.hovered() {
            palette.fg.gamma_multiply(0.07)
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, 6.0, fill);
        paint_icon(&painter, rect.center(), Icon::Menu, palette.fg);
        response.on_hover_text(label::MENU_HINT)
    });
    // The title is centred on the bar, between margins as wide as the buttons on the right.
    let margin = BAR_PADDING * 2.0 + BAR_BUTTON * 4.0;
    let room = Rect::from_min_max(
        Pos2::new(bar.min.x + margin, bar.min.y),
        Pos2::new(bar.max.x - margin, bar.max.y),
    );
    let text = painter.with_clip_rect(room);
    let centre = bar.center();
    match subtitle {
        None => {
            text.text(
                centre,
                egui::Align2::CENTER_CENTER,
                title,
                egui::FontId::proportional(15.0),
                palette.fg,
            );
        }
        Some(subtitle) => {
            let title_at = centre - Vec2::new(0.0, 8.0);
            text.text(
                title_at,
                egui::Align2::CENTER_CENTER,
                title,
                egui::FontId::proportional(15.0),
                palette.fg,
            );
            let subtitle_at = centre + Vec2::new(0.0, 10.0);
            let dim = palette.fg.gamma_multiply(0.55);
            text.text(
                subtitle_at,
                egui::Align2::CENTER_CENTER,
                subtitle,
                egui::FontId::proportional(12.0),
                dim,
            );
        }
    }
    menu
}

/// A round window button of the title bar: a 24-point circle that darkens under the pointer.
fn window_button(ui: &mut egui::Ui, rect: Rect, icon: Icon, palette: &Palette, hint: &str) -> egui::Response {
    let response = ui.interact(rect, ui.scope_id().with(("window-button", hint)), Sense::click());
    let alpha = if response.is_pointer_button_down_on() {
        0.3
    } else if response.hovered() {
        0.15
    } else {
        0.1
    };
    ui.painter()
        .circle_filled(rect.center(), 12.0, palette.fg.gamma_multiply(alpha));
    paint_icon(ui.painter(), rect.center(), icon, palette.fg);
    response.on_hover_text(hint)
}

/// Draws a button's picture, 16 points wide at most, around `centre`.
fn paint_icon(painter: &egui::Painter, centre: Pos2, icon: Icon, colour: Color32) {
    let stroke = egui::Stroke::new(1.5, colour);
    let at = |x: f32, y: f32| centre + Vec2::new(x, y);
    match icon {
        Icon::Menu => {
            for y in [-4.0, 0.0, 4.0] {
                painter.line_segment([at(-6.0, y), at(6.0, y)], stroke);
            }
        }
        Icon::Minimise => {
            painter.line_segment([at(-4.0, 3.5), at(4.0, 3.5)], stroke);
        }
        Icon::Maximise => {
            let square = Rect::from_center_size(centre, Vec2::splat(8.0));
            painter.rect_stroke(square, 1.0, stroke, egui::StrokeKind::Middle);
        }
        Icon::Restore => {
            let square = Rect::from_min_size(at(-4.0, -2.0), Vec2::splat(6.0));
            painter.rect_stroke(square, 1.0, stroke, egui::StrokeKind::Middle);
            painter.add(egui::Shape::line(
                vec![at(-2.0, -4.0), at(4.0, -4.0), at(4.0, 2.0)],
                stroke,
            ));
        }
        Icon::Close => {
            painter.line_segment([at(-4.0, -4.0), at(4.0, 4.0)], stroke);
            painter.line_segment([at(4.0, -4.0), at(-4.0, 4.0)], stroke);
        }
    }
}

/// The window's rectangle while its edges resize it: not when it is maximised or full screen.
fn resize_frame(ui: &egui::Ui) -> Option<Rect> {
    ui.input(|input| {
        let viewport = input.viewport();
        let fixed = viewport.maximized.unwrap_or(false) || viewport.fullscreen.unwrap_or(false);
        (!fixed).then(|| input.viewport_rect())
    })
}

/// Shows the resize cursor on the edges of `frame` and starts the desktop's resize on a press there.
fn resize_edges(ui: &egui::Ui, frame: Option<Rect>) {
    let Some(frame) = frame else {
        return;
    };
    let Some(direction) = ui
        .input(|input| input.pointer.hover_pos())
        .and_then(|pos| edge_at(frame, pos))
    else {
        return;
    };
    ui.ctx().set_cursor_icon(resize_cursor(direction));
    if ui.input(|input| input.pointer.primary_pressed()) {
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
    }
}

/// The edge or corner of `window` a press at `pos` resizes from: within [`RESIZE_BAND`] of an edge, and a corner within
/// [`RESIZE_CORNER`] of it along either edge.
fn edge_at(window: Rect, pos: Pos2) -> Option<egui::ResizeDirection> {
    use egui::ResizeDirection as Direction;
    if !window.contains(pos) {
        return None;
    }
    let (west, east) = (pos.x - window.min.x, window.max.x - pos.x);
    let (north, south) = (pos.y - window.min.y, window.max.y - pos.y);
    let side = |start: f32, end: f32, reach: f32| -> i8 {
        if start < reach {
            -1
        } else if end < reach {
            1
        } else {
            0
        }
    };
    let corner = (side(west, east, RESIZE_CORNER), side(north, south, RESIZE_CORNER));
    let edge = (side(west, east, RESIZE_BAND), side(north, south, RESIZE_BAND));
    if edge == (0, 0) {
        return None;
    }
    let (x, y) = if corner.0 != 0 && corner.1 != 0 { corner } else { edge };
    Some(match (x, y) {
        (-1, -1) => Direction::NorthWest,
        (1, -1) => Direction::NorthEast,
        (-1, 1) => Direction::SouthWest,
        (1, 1) => Direction::SouthEast,
        (0, -1) => Direction::North,
        (0, 1) => Direction::South,
        (-1, 0) => Direction::West,
        _ => Direction::East,
    })
}

/// The pointer's shape over a resizing edge.
fn resize_cursor(direction: egui::ResizeDirection) -> egui::CursorIcon {
    use egui::ResizeDirection as Direction;
    match direction {
        Direction::North => egui::CursorIcon::ResizeNorth,
        Direction::South => egui::CursorIcon::ResizeSouth,
        Direction::East => egui::CursorIcon::ResizeEast,
        Direction::West => egui::CursorIcon::ResizeWest,
        Direction::NorthEast => egui::CursorIcon::ResizeNorthEast,
        Direction::SouthEast => egui::CursorIcon::ResizeSouthEast,
        Direction::NorthWest => egui::CursorIcon::ResizeNorthWest,
        Direction::SouthWest => egui::CursorIcon::ResizeSouthWest,
    }
}

/// Text in the middle of an area with no frame yet.
fn waiting(painter: &egui::Painter, area: Rect, text: &str) {
    painter.text(
        area.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(16.0),
        Color32::GRAY,
    );
}

/// A cast frame as an egui image: `BGRx` as opaque colours, `BGRA` as premultiplied ones (what a compositor's buffers
/// hold).
fn frame_image(frame: &CastFrame) -> ColorImage {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let stride = (frame.stride as usize).max(width * 4);
    let mut pixels = Vec::with_capacity(width * height);
    for row in frame.data.chunks(stride).take(height) {
        let Some(row) = row.get(..width * 4) else {
            break;
        };
        pixels.extend(row.as_chunks::<4>().0.iter().map(|bgra| match frame.pixels {
            CastPixels::Bgrx => Color32::from_rgb(bgra[2], bgra[1], bgra[0]),
            CastPixels::Bgra => Color32::from_rgba_premultiplied(bgra[2], bgra[1], bgra[0], bgra[3]),
        }));
    }
    pixels.resize(width * height, Color32::BLACK);
    ColorImage::new([width, height], pixels)
}

/// The evdev code of a pointer button.
fn button_code(button: egui::PointerButton) -> u32 {
    match button {
        egui::PointerButton::Primary => BTN_LEFT,
        egui::PointerButton::Secondary => BTN_RIGHT,
        egui::PointerButton::Middle => BTN_MIDDLE,
        egui::PointerButton::Extra1 => BTN_SIDE,
        egui::PointerButton::Extra2 => BTN_EXTRA,
    }
}

/// Lines of a wheel as 120ths of a detent.
#[allow(clippy::cast_possible_truncation)]
fn detents(lines: f32) -> i32 {
    // A wheel reports a few lines at a time; the clamp keeps the cast in range for anything it could report.
    (lines * DETENT).round().clamp(-1.0e6, 1.0e6) as i32
}

/// A logical side, in points, as whole logical pixels no smaller than [`MIN_LOGICAL`].
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn side(points: f32) -> u32 {
    // Clamped to [MIN_LOGICAL, MAX_SIDE] first, so the cast keeps the value.
    points.round().clamp(MIN_LOGICAL, logical(crate::MAX_SIDE)) as u32
}

/// `side` logical pixels at `scale_percent`, in pixels, within what `output.add` and `apply` take.
fn scaled(side: u32, scale_percent: u32) -> u32 {
    let pixels = (u64::from(side) * u64::from(scale_percent) + 50) / 100;
    u32::try_from(pixels).unwrap_or(u32::MAX).clamp(1, crate::MAX_SIDE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bgrx_frame_becomes_opaque_colours_and_the_stride_padding_is_skipped() {
        let frame = CastFrame {
            width: 2,
            height: 2,
            stride: 12,
            pixels: CastPixels::Bgrx,
            data: vec![
                1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, //
                7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9,
            ],
        };
        let image = frame_image(&frame);
        assert_eq!(image.size, [2, 2]);
        assert_eq!(
            image.pixels,
            vec![
                Color32::from_rgb(3, 2, 1),
                Color32::from_rgb(6, 5, 4),
                Color32::from_rgb(9, 8, 7),
                Color32::from_rgb(12, 11, 10),
            ]
        );
    }

    #[test]
    fn a_short_frame_is_padded_rather_than_read_past_its_end() {
        let frame = CastFrame {
            width: 2,
            height: 2,
            stride: 8,
            pixels: CastPixels::Bgra,
            data: vec![0, 0, 255, 255, 0, 255, 0, 255],
        };
        let image = frame_image(&frame);
        assert_eq!(image.pixels.len(), 4);
        assert_eq!(image.pixels[0], Color32::from_rgba_premultiplied(255, 0, 0, 255));
        assert_eq!(image.pixels[3], Color32::BLACK);
    }

    #[test]
    fn a_press_resizes_from_the_edge_or_corner_it_is_on() {
        use egui::ResizeDirection as Direction;
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        assert_eq!(edge_at(window, Pos2::new(400.0, 300.0)), None, "the middle");
        assert_eq!(edge_at(window, Pos2::new(400.0, 2.0)), Some(Direction::North));
        assert_eq!(edge_at(window, Pos2::new(799.0, 300.0)), Some(Direction::East));
        assert_eq!(edge_at(window, Pos2::new(400.0, 597.0)), Some(Direction::South));
        assert_eq!(edge_at(window, Pos2::new(1.0, 300.0)), Some(Direction::West));
        assert_eq!(
            edge_at(window, Pos2::new(10.0, 2.0)),
            Some(Direction::NorthWest),
            "along the top, near the corner"
        );
        assert_eq!(
            edge_at(window, Pos2::new(2.0, 10.0)),
            Some(Direction::NorthWest),
            "along the side, near the corner"
        );
        assert_eq!(edge_at(window, Pos2::new(795.0, 590.0)), Some(Direction::SouthEast));
        assert_eq!(
            edge_at(window, Pos2::new(10.0, 10.0)),
            None,
            "near the corner but on no edge"
        );
        assert_eq!(edge_at(window, Pos2::new(900.0, 2.0)), None, "outside");
    }

    #[test]
    fn sizes_scale_and_round_within_the_output_limits() {
        assert_eq!(scaled(1280, 125), 1600);
        assert_eq!(scaled(1001, 150), 1502, "1501.5 rounds up");
        assert_eq!(scaled(8000, 200), crate::MAX_SIDE);
        assert_eq!(side(10.0), 64);
        assert_eq!(side(799.6), 800);
        assert_eq!(detents(1.0), 120);
        assert_eq!(detents(-0.5), -60);
        assert_eq!(button_code(egui::PointerButton::Secondary), BTN_RIGHT);
    }

    #[test]
    fn the_installed_fonts_have_a_glyph_for_every_window_text() {
        let mut installed = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), fonts());
        let mut texts: Vec<String> = label::ALL.iter().map(|text| (*text).to_owned()).collect();
        texts.push(size_label(1920, 1080));
        texts.push(scale_label(125));
        texts.push(title_for("NESTED-1"));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            let font = egui::FontId::new(14.0, family);
            for text in &texts {
                let missing: String = text.chars().filter(|&c| !installed.has_glyph(&font, c)).collect();
                assert!(missing.is_empty(), "{font:?} has no glyph for {missing:?} in {text:?}");
            }
        }
    }
}
