//! The devkit's windows: one per output of the session, each with the toolbar, the output's stream and, on request, the
//! session's log.
//!
//! The first output (the lowest number) is shown in eframe's root window; every other output gets a viewport of its own,
//! a real host window. Each window:
//!
//! - draws its output's newest cast frame as a texture at the output's logical size (one session logical pixel per host
//!   logical pixel), from the top-left corner of the area under the toolbar;
//! - sends what the pointer does over that area to the session as absolute motion, buttons and scroll in the layout's
//!   coordinates, or as one touch point while *Emulate touch* is on; a click there gives the stream the focus, and while it
//!   has it (and the window has the host's), the host keyboard's evdev keys go to the session ([`crate::host`]);
//! - follows its size: when the area under the toolbar stays a different size from the output's logical size for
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

/// The room the toolbar and the status line take above the stream, in points, used to size a window before its toolbar
/// was laid out once.
const CHROME: f32 = 64.0;

/// The smallest output the window drives, in logical pixels.
const MIN_LOGICAL: f32 = 64.0;

/// How long the area under the toolbar must keep a new size before the output follows it.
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
            .with_inner_size(initial_size(first))
            .with_min_inner_size(Vec2::new(MIN_LOGICAL * 4.0, MIN_LOGICAL * 2.0 + CHROME)),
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
    format!("Gnoblin devkit: {} ({})", output.connector, output.mode)
}

/// The size a new window opens at: the output's logical size and room for the toolbar.
fn initial_size(output: &DevkitOutput) -> Vec2 {
    Vec2::new(
        logical(output.width).max(MIN_LOGICAL * 4.0),
        logical(output.height).max(MIN_LOGICAL) + CHROME,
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
    show_log: bool,
    /// The output's logical size when the window last looked.
    last_logical: (u32, u32),
    /// A size the area under the toolbar has had since an instant, which the output does not have yet.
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
            show_log: false,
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
    log: VecDeque<String>,
    log_seen: u64,
    root_title: String,
}

impl Devkit {
    fn new(creation: &eframe::CreationContext<'_>, session: NestedSession, link: DevkitLink) -> Result<Self, String> {
        let ctx = creation.egui_ctx.clone();
        // Ctrl with + and - belong to the session while the stream has the keyboard; the toolbar does not zoom.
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

    /// One output's window: the toolbar, the status line, the log when shown, and the stream. Answers whether the
    /// stream has the keyboard.
    fn window(&mut self, ui: &mut egui::Ui, viewport: ViewportId, number: u64) -> bool {
        let Some(output) = self.outputs.iter().find(|output| output.number == number).cloned() else {
            return false;
        };
        if viewport != ViewportId::ROOT && ui.input(|input| input.viewport().close_requested()) {
            self.send(SessionCommand::RemoveOutput(number));
        }
        egui::Panel::top(("toolbar", number)).show(ui, |ui| self.toolbar(ui, &output));
        let show_log = self.windows.get(&number).is_some_and(|window| window.show_log);
        if show_log {
            egui::Panel::bottom(("log", number))
                .resizable(true)
                .default_size(180.0)
                .show(ui, |ui| self.log_view(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::BLACK))
            .show(ui, |ui| self.stream_view(ui, viewport, &output))
            .inner
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, output: &DevkitOutput) {
        let number = output.number;
        let pixels = output.pixels().unwrap_or((output.width, output.height));
        let scale_percent = output.scale_percent();
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Add output")
                .on_hover_text("A new virtual output the size of this one, in a window of its own")
                .clicked()
            {
                self.send(SessionCommand::AddOutput {
                    width: pixels.0,
                    height: pixels.1,
                    scale_percent,
                });
            }
            let removable = self.outputs.len() > 1;
            if ui
                .add_enabled(removable, egui::Button::new("Remove output"))
                .on_disabled_hover_text("The session's last output stays; close the window to quit")
                .clicked()
            {
                self.send(SessionCommand::RemoveOutput(number));
            }
            ui.menu_button("Size", |ui| {
                for &(width, height) in SIZE_PRESETS {
                    if ui
                        .radio(pixels == (width, height), format!("{width} × {height}"))
                        .clicked()
                    {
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
                    if ui.radio(scale_percent == scale, format!("Scale {scale} %")).clicked() {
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
            let grab = ui
                .add_enabled(can_grab, egui::Button::selectable(self.grab, "Grab input"))
                .on_hover_text(
                    "Keep the desktop's shortcuts (Super, Alt+Tab) for the session while this window has the keyboard",
                )
                .on_disabled_hover_text("The desktop does not offer zwp_keyboard_shortcuts_inhibit_manager_v1");
            if grab.clicked() {
                self.grab = !self.grab;
                self.flags.grab.store(self.grab, Ordering::Relaxed);
            }
            ui.toggle_value(&mut self.touch, "Emulate touch")
                .on_hover_text("The left button and the pointer's motion become one touch point");
            ui.separator();
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.command_line)
                    .hint_text("Command to run in the session")
                    .desired_width(220.0),
            );
            let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui.button("Run").clicked() || entered {
                self.launch();
            }
            ui.separator();
            let plugins = ui.menu_button("Plugins", |ui| self.plugin_menu(ui));
            if plugins.response.clicked() {
                self.send(SessionCommand::RefreshPlugins);
            }
            if ui
                .button("Reload")
                .on_hover_text("Reload the session's configuration")
                .clicked()
            {
                self.send(SessionCommand::Reload);
            }
            if ui.button("Screenshot").clicked() {
                self.send(SessionCommand::Screenshot);
            }
            let window = self.windows.entry(number).or_insert_with(|| OutputWindow::new(output));
            ui.toggle_value(&mut window.show_log, "Log");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{}  {} px  scale {:.2}  {} × {} at {}, {}",
                output.connector, output.mode, output.scale, output.width, output.height, output.x, output.y
            ));
            ui.separator();
            ui.label(if self.input_ready {
                "input ready"
            } else {
                "input not connected"
            });
            if self.grab {
                ui.separator();
                ui.label(if self.flags.grab_active.load(Ordering::Relaxed) {
                    "shortcuts grabbed"
                } else {
                    "shortcuts not grabbed"
                });
            }
            if let Some(failure) = self.streams.get(&number).and_then(|stream| stream.receiver.failure()) {
                ui.separator();
                ui.colored_label(ui.visuals().warn_fg_color, failure);
            }
            if let Some(reason) = &self.ended {
                ui.separator();
                ui.colored_label(ui.visuals().error_fg_color, format!("session gone: {reason}"));
            } else if !self.status.is_empty() {
                ui.separator();
                ui.label(&self.status);
            }
        });
    }

    fn plugin_menu(&mut self, ui: &mut egui::Ui) {
        if self.plugins.is_empty() {
            ui.label("No plugins reported");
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
        if ui.button("Refresh").clicked() {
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

    /// The stream area: the newest frame, the window's size, and the pointer's input. Answers whether the stream has the
    /// keyboard.
    fn stream_view(&mut self, ui: &mut egui::Ui, viewport: ViewportId, output: &DevkitOutput) -> bool {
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
        self.forward_pointer(ui, output, image, &response);
        response.has_focus() && ui.input(|input| input.viewport().focused.unwrap_or(false))
    }

    /// Drives the output at the size of the area under the toolbar once it settled, and fits the window to an output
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

    /// Sends what the pointer did over the stream this frame.
    fn forward_pointer(&mut self, ui: &egui::Ui, output: &DevkitOutput, image: Rect, response: &egui::Response) {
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
                        if !image.contains(pos) {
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
            egui::CentralPanel::default().show(ui, |ui| {
                ui.label(self.ended.as_deref().unwrap_or("The session has no output"));
            });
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
                .with_inner_size(initial);
            keyboard |= ctx.show_viewport_immediate(viewport, builder, |ui, _| self.window(ui, viewport, number));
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
}
