//! The devkit's windows: one per output of the session, and the session's log on request.
//!
//! The first output (the lowest number) is shown in eframe's root window; every other output gets a viewport of its own,
//! a real host window. The devkit draws each window's frame itself, after the old nested session's window: a thin dark
//! 32-point title bar with the title (`Gnoblin session (NESTED-1)`) centred in small light-grey text, plain glyph
//! buttons at the right (the menu `≡`, which opens the session's actions, then minimise, maximise and close), and a
//! 4-point border of the bar's colour round the stream; dragging the bar moves the window, a double click maximises it,
//! and the edges resize it. Below the bar is the output's stream and nothing else. Each output's window:
//!
//! - draws its output's newest cast frame as a texture at the output's logical size (one session logical pixel per host
//!   logical pixel), from the top-left corner of the area inside the frame;
//! - sends what the pointer does over that area to the session as absolute motion, buttons and scroll in the layout's
//!   coordinates, or as one touch point while *Emulate touch* is on; a click there gives the stream the focus, and while it
//!   has it (and the window has the host's), the host keyboard's evdev keys go to the session ([`crate::host`]);
//! - follows its size: when the area inside the frame stays a different size from the output's logical size for
//!   [`SETTLE`], the output is driven at that size (in pixels at the output's scale); when the output's size changes
//!   for another reason (the *Size* menu, `gnoblinctl`), the window is resized to fit it.
//!
//! The menu's *Renderer* submenu starts a session the devkit started again with another renderer (a thread of its own
//! stops it and starts the next at the outputs' sizes, and the session thread serves the new one); the menu's status
//! lines name the output, the renderer, the cast's frame rate and what a frame costs the window to upload, which the
//! log window also gets every [`STATS_LOG_PERIOD`]. *Show stats* (and Ctrl+Shift+F12) shows the stats panel over the
//! first output's stream ([`crate::panel`]).
//!
//! The menus are drawn with the devkit's own rows on egui's style as [`crate::style`] sets it: square, flat, the title
//! bar's colours, each menu as wide as its longest row's measured text, every row one line high.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::containers::menu::SubMenu;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Vec2, ViewportId};
use gnoblin_devkit::launch::{self, LOG_LINES, NestedSession};
use gnoblin_devkit::link::{DevkitLink, DevkitOutput};
use gnoblin_devkit::renderer::{Renderer, RendererChoice};
use gnoblin_devkit::stats::FrameHistory;
use gnoblin_devkit::stream::CastReceiver;
use gnoblin_devkit::switches::{PluginSwitches, RowState};

use crate::SessionPlan;
use crate::egl::Egl;
use crate::host::{HostFlags, HostInput, STATS_SHORTCUT};
use crate::panel::{CastPath, OutputView, PanelView, StatsPanel};
use crate::style::{self, Mark, Row, colour};
use crate::texture::CastTexture;
use crate::worker::{SessionCommand, SessionInput, SessionWorker, Update};

/// The application id of every devkit window (the Wayland `xdg_toplevel` app id): the one the old nested session's
/// windows had, so the desktop groups them under the `org.gnoblin.Session.desktop` entry
/// (`packaging/session/org.gnoblin.Session.desktop`). eframe is built without X11, so there is no `WM_CLASS` to set.
const APP_ID: &str = "org.gnoblin.Session";

/// The height of the title bar, in points: the old nested session window's bar.
const TITLE_BAR: f32 = 32.0;

/// The width of the frame's border round the stream (left, right and bottom), in points. There is none while the window
/// is maximised or full screen.
const BORDER: i8 = 4;

/// How far in from a window's edge a press resizes the window, in points.
const RESIZE_BAND: f32 = 6.0;

/// How far along an edge from a corner a press resizes from that corner, in points.
const RESIZE_CORNER: f32 = 16.0;

/// The width of a title bar button's hit area, in points; it is as high as the bar, and its hover highlight fills it.
const BAR_BUTTON: f32 = 36.0;

/// From the window's right edge to the centre of the close button's glyph, in points.
const CLOSE_CENTRE: f32 = 18.0;

/// The side of a title bar button's glyph, in points.
const GLYPH: f32 = 10.0;

/// The width of a glyph's lines, in points.
const GLYPH_LINE: f32 = 2.0;

/// The size of the title's text, in points: the reference's title is as wide as egui's Ubuntu Light at this size.
const TITLE_SIZE: f32 = 14.0;

/// How often the window looks at a pending plugin switch again (to fail it once it timed out).
const SWITCH_POLL: Duration = Duration::from_millis(250);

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
    pub const SUBTITLE_SEPARATOR: &str = " — ";
    pub const SWITCHING_ON: &str = "switching on…";
    pub const SWITCHING_OFF: &str = "switching off…";
    pub const SWITCH_FAILED: &str = "switch failed";
    pub const UNLISTED: &str = "not listed";
    pub const RENDERER: &str = "Renderer";
    pub const RENDERER_HINT: &str = "Starts the session again drawing with this renderer: the programs running in it end, and the command the devkit was started with runs again";
    pub const RENDERER_ATTACHED: &str = "An attached session draws with the renderer it was started with";
    pub const RESTARTING: &str = "Restarting the session with ";
    pub const AUTOMATIC: &str = "automatic";
    pub const RENDERER_UNKNOWN: &str = "renderer unknown";
    pub const SHOW_STATS: &str = "Show stats";
    pub const STATS_SHORTCUT: &str = "Ctrl+Shift+F12";
    pub const OUTPUT_SECTION: &str = "Output";
    pub const INPUT_SECTION: &str = "Input";
    pub const RUN_SECTION: &str = "Run";
    pub const SESSION_SECTION: &str = "Session";
    pub const PLUGINS_ON: &str = " on";

    /// Every text above.
    #[cfg(test)]
    pub const ALL: &[&str] = &[
        MENU_HINT,
        SHOW_STATS,
        STATS_SHORTCUT,
        OUTPUT_SECTION,
        INPUT_SECTION,
        RUN_SECTION,
        SESSION_SECTION,
        PLUGINS_ON,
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
        SUBTITLE_SEPARATOR,
        SWITCHING_ON,
        SWITCHING_OFF,
        SWITCH_FAILED,
        UNLISTED,
        RENDERER,
        RENDERER_HINT,
        RENDERER_ATTACHED,
        RESTARTING,
        AUTOMATIC,
        RENDERER_UNKNOWN,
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
/// windows go. `plan` is how a started session was started, for the *Renderer* menu to start it again; `renderer` is
/// what it draws with.
pub fn run(
    session: NestedSession,
    link: DevkitLink,
    first: &DevkitOutput,
    plan: Option<SessionPlan>,
    renderer: Option<Renderer>,
) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: window_builder(&title(first), initial_size(first)),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        APP_ID,
        options,
        Box::new(move |creation| Ok(Box::new(Devkit::new(creation, session, link, plan, renderer)?))),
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

/// Every devkit window's builder: no decorations of the desktop's (the devkit draws its own frame), the devkit's
/// application id, and room for the frame round the smallest output.
fn window_builder(title: &str, inner: Vec2) -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(title)
        .with_app_id(APP_ID)
        .with_decorations(false)
        .with_inner_size(inner)
        .with_min_inner_size(Vec2::new(
            MIN_LOGICAL * 4.0 + border() * 2.0,
            MIN_LOGICAL * 2.0 + TITLE_BAR + border(),
        ))
}

/// The size a new window opens at: the output's logical size and room for the frame.
fn initial_size(output: &DevkitOutput) -> Vec2 {
    Vec2::new(
        logical(output.width).max(MIN_LOGICAL * 4.0) + border() * 2.0,
        logical(output.height).max(MIN_LOGICAL) + TITLE_BAR + border(),
    )
}

/// [`BORDER`] in points.
fn border() -> f32 {
    f32::from(BORDER)
}

/// The panel under the title bar: the frame's border round what it shows, while `frame` (the window's rectangle while
/// its edges resize it) is set; none while the window is maximised or full screen.
fn framed(frame: Option<Rect>) -> egui::Frame {
    let side = if frame.is_some() { BORDER } else { 0 };
    egui::Frame::NONE.fill(colour::FRAME).inner_margin(egui::Margin {
        left: side,
        right: side,
        top: 0,
        bottom: side,
    })
}

/// The actions menu of a title bar's menu button: under the button, its right edge at the button's, and closed only by
/// a click outside it (or an action that closes it), so flipping a plugin's switch or refreshing the list keeps it open.
fn actions_menu(button: &egui::Response) -> egui::Popup<'static> {
    egui::Popup::menu(button)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

/// What a menu asks the window to do.
#[derive(Clone, Debug, PartialEq)]
enum MenuAction {
    AddOutput,
    RemoveOutput,
    Resize {
        width: u32,
        height: u32,
        scale_percent: u32,
    },
    Grab(bool),
    Run,
    TogglePlugin(String),
    RefreshPlugins,
    Renderer(RendererChoice),
    Reload,
    Screenshot,
    ShowStats(bool),
}

/// What the actions menu shows. *Emulate touch*, *Show log* and the command line change in place; the rest are
/// [`MenuAction`]s.
struct MenuModel<'a> {
    output: &'a DevkitOutput,
    removable: bool,
    can_grab: bool,
    grab: bool,
    touch: &'a mut bool,
    command_line: &'a mut String,
    switches: &'a PluginSwitches,
    /// The renderer choice of a session the devkit started; `None` for an attached one.
    choice: Option<RendererChoice>,
    /// What the session draws with, when the devkit knows.
    renderer: Option<Renderer>,
    restarting: bool,
    show_log: &'a mut bool,
    show_stats: bool,
    /// The lines of state under the actions, and their colours.
    status: Vec<(String, Color32)>,
    /// How many of the first status lines the menu is as wide as (the output's and the input's, which keep their
    /// length); the later ones (messages, failures, paths) are cut to the menu's width and whole under the pointer.
    measured_status: usize,
}

/// The actions menu: the output's, the input's and the session's actions under their headers, then the status lines.
/// It is as wide as its widest row (the status lines are cut to that, and shown whole under the pointer), and its
/// submenus each as wide as theirs. Answers what was asked.
fn actions_menu_ui(ui: &mut egui::Ui, model: &mut MenuModel<'_>) -> Vec<MenuAction> {
    let mut actions = Vec::new();
    let output = model.output;
    let pixels = output.pixels().unwrap_or((output.width, output.height));
    let weak = colour::TEXT_BACKDROP;
    let size_state = format!("{} · {} %", size_label(pixels.0, pixels.1), output.scale_percent());
    let on = model.switches.rows().filter(|row| row.on()).count();
    let plugins_state = format!("{on}/{}{}", model.switches.rows().len(), label::PLUGINS_ON);
    let renderer_state = renderer_label(model.renderer, model.choice.unwrap_or(RendererChoice::Config));
    let renderer_enabled = model.choice.is_some() && !model.restarting;
    let add = Row::new(label::ADD_OUTPUT);
    let remove = Row::new(label::REMOVE_OUTPUT).enabled(model.removable);
    let size = Row::new(label::SIZE).state(&size_state, weak).submenu();
    let grab = Row::new(label::GRAB_INPUT)
        .mark(Mark::Check(model.grab))
        .enabled(model.can_grab);
    let touch = Row::new(label::EMULATE_TOUCH).mark(Mark::Check(*model.touch));
    let plugins = Row::new(label::PLUGINS).state(&plugins_state, weak).submenu();
    let renderer = Row::new(label::RENDERER)
        .state(&renderer_state, weak)
        .submenu()
        .enabled(renderer_enabled);
    let reload = Row::new(label::RELOAD);
    let screenshot = Row::new(label::SCREENSHOT);
    let log = Row::new(label::SHOW_LOG).mark(Mark::Check(*model.show_log));
    let stats = Row::new(label::SHOW_STATS)
        .mark(Mark::Check(model.show_stats))
        .state(label::STATS_SHORTCUT, weak);
    let painter = ui.painter().clone();
    // The command field is wide enough for its hint, with the Run button beside it.
    let field = style::text_width(&painter, label::COMMAND_HINT, style::TEXT_SIZE) + COMMAND_FIELD_PADDING;
    let run_row = style::label_column()
        + field
        + ui.spacing().item_spacing.x
        + style::flat_button_width(&painter, label::RUN)
        + style::trailing_margin();
    let width = style::menu_width(
        [
            add, remove, size, grab, touch, plugins, renderer, reload, screenshot, log, stats,
        ]
        .iter()
        .map(|row| row.width(&painter))
        .chain(
            [
                label::OUTPUT_SECTION,
                label::INPUT_SECTION,
                label::RUN_SECTION,
                label::SESSION_SECTION,
            ]
            .map(|text| style::header_width(&painter, text)),
        )
        .chain([run_row])
        .chain(
            model
                .status
                .iter()
                .take(model.measured_status)
                .map(|(text, _)| style::status_width(&painter, text)),
        ),
    );
    ui.set_width(width);

    style::header(ui, label::OUTPUT_SECTION);
    if style::row(ui, add).on_hover_text(label::ADD_OUTPUT_HINT).clicked() {
        actions.push(MenuAction::AddOutput);
        ui.close();
    }
    let response = style::row(ui, remove);
    if model.removable {
        if response.clicked() {
            actions.push(MenuAction::RemoveOutput);
            ui.close();
        }
    } else {
        response.on_hover_text(label::REMOVE_OUTPUT_DISABLED);
    }
    let response = style::row(ui, size);
    SubMenu::new().show(ui, &response, |ui| {
        if let Some(action) = size_menu(ui, output) {
            actions.push(action);
            ui.close();
        }
    });

    style::header(ui, label::INPUT_SECTION);
    let response = style::row(ui, grab);
    let response = if model.can_grab {
        response.on_hover_text(label::GRAB_INPUT_HINT)
    } else {
        response.on_hover_text(label::GRAB_INPUT_DISABLED)
    };
    if response.clicked() {
        actions.push(MenuAction::Grab(!model.grab));
    }
    if style::row(ui, touch).on_hover_text(label::EMULATE_TOUCH_HINT).clicked() {
        *model.touch = !*model.touch;
    }

    style::header(ui, label::RUN_SECTION);
    let run = ui.horizontal(|ui| {
        ui.add_space(style::label_column());
        let button = style::flat_button_width(ui.painter(), label::RUN);
        let room = ui.available_width() - style::trailing_margin() - ui.spacing().item_spacing.x - button;
        let field = ui.add(
            egui::TextEdit::singleline(model.command_line)
                .hint_text(label::COMMAND_HINT)
                .margin(Vec2::new(6.0, 4.0))
                .desired_width(room),
        );
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        style::flat_button(ui, label::RUN).clicked() || entered
    });
    ui.add_space(4.0);
    if run.inner {
        actions.push(MenuAction::Run);
        ui.close();
    }

    style::header(ui, label::SESSION_SECTION);
    let response = style::row(ui, plugins);
    SubMenu::new().show(ui, &response, |ui| {
        let rows = plugin_menu(ui, model.switches);
        if let Some((name, _)) = rows.iter().find(|(_, switch)| switch.changed()) {
            actions.push(MenuAction::TogglePlugin(name.clone()));
        }
        style::separator(ui);
        if style::row(ui, Row::new(label::REFRESH)).clicked() {
            actions.push(MenuAction::RefreshPlugins);
        }
    });
    let response = style::row(ui, renderer);
    match model.choice {
        Some(current) if renderer_enabled => {
            SubMenu::new().show(ui, &response, |ui| {
                if let Some(choice) = renderer_menu(ui, current, model.renderer) {
                    actions.push(MenuAction::Renderer(choice));
                    ui.close();
                }
            });
        }
        None => {
            response.on_hover_text(label::RENDERER_ATTACHED);
        }
        Some(_) => {}
    }
    if style::row(ui, reload).on_hover_text(label::RELOAD_HINT).clicked() {
        actions.push(MenuAction::Reload);
        ui.close();
    }
    if style::row(ui, screenshot).clicked() {
        actions.push(MenuAction::Screenshot);
        ui.close();
    }
    if style::row(ui, log).clicked() {
        *model.show_log = !*model.show_log;
    }
    if style::row(ui, stats).clicked() {
        actions.push(MenuAction::ShowStats(!model.show_stats));
    }

    if !model.status.is_empty() {
        style::separator(ui);
        for (text, colour) in &model.status {
            style::status_line(ui, text, *colour);
        }
    }
    actions
}

/// The room a text field needs round its text: its margins and the cursor, in points.
const COMMAND_FIELD_PADDING: f32 = 20.0;

/// The *Size* submenu: the size presets, then the scales. Answers the resize a click asked for.
fn size_menu(ui: &mut egui::Ui, output: &DevkitOutput) -> Option<MenuAction> {
    let pixels = output.pixels().unwrap_or((output.width, output.height));
    let scale_percent = output.scale_percent();
    let sizes: Vec<String> = SIZE_PRESETS
        .iter()
        .map(|&(width, height)| size_label(width, height))
        .collect();
    let scales: Vec<String> = SCALE_PRESETS.iter().map(|&scale| scale_label(scale)).collect();
    let painter = ui.painter().clone();
    ui.set_width(style::menu_width(
        sizes
            .iter()
            .chain(&scales)
            .map(|text| Row::new(text).mark(Mark::Radio(true)).width(&painter)),
    ));
    let mut action = None;
    for (&(width, height), text) in SIZE_PRESETS.iter().zip(&sizes) {
        if style::row(ui, Row::new(text).mark(Mark::Radio(pixels == (width, height)))).clicked() {
            action = Some(MenuAction::Resize {
                width,
                height,
                scale_percent,
            });
        }
    }
    style::separator(ui);
    for (&scale, text) in SCALE_PRESETS.iter().zip(&scales) {
        if style::row(ui, Row::new(text).mark(Mark::Radio(scale_percent == scale))).clicked() {
            // The same logical size at the new scale, so the window keeps its size.
            action = Some(MenuAction::Resize {
                width: scaled(output.width, scale),
                height: scaled(output.height, scale),
                scale_percent: scale,
            });
        }
    }
    action
}

/// The *Renderer* submenu: each choice, the one `current` marked, and what *As config.kdl says* resolved to beside
/// it. Answers another choice that was clicked.
fn renderer_menu(ui: &mut egui::Ui, current: RendererChoice, drawing: Option<Renderer>) -> Option<RendererChoice> {
    let resolved = renderer_label(drawing, RendererChoice::Config);
    let row = |choice: RendererChoice| {
        let row = Row::new(choice.label()).mark(Mark::Radio(current == choice));
        if choice == RendererChoice::Config && current == RendererChoice::Config {
            row.state(&resolved, colour::TEXT_BACKDROP)
        } else {
            row
        }
    };
    let painter = ui.painter().clone();
    ui.set_width(style::menu_width(
        RendererChoice::ALL.iter().map(|&choice| row(choice).width(&painter)),
    ));
    let mut picked = None;
    for choice in RendererChoice::ALL {
        let clicked = style::row(ui, row(choice))
            .on_hover_text(label::RENDERER_HINT)
            .clicked();
        if clicked && current != choice {
            picked = Some(choice);
        }
    }
    picked
}

/// The plugin menu's rows: each plugin's switch with its name, and its state right-aligned beside it, the plugins in
/// alphabetical order ([`PluginSwitches::rows`]). Every row keeps its place, its id (salted with the plugin's name, not
/// its position) and its size through a switch and a new list: the menu is as wide as its longest name with the
/// longest state a row can show beside it. The plugin's error shows under the pointer. Answers each row's plugin and
/// switch; the one whose switch was clicked has `changed()`.
fn plugin_menu(ui: &mut egui::Ui, switches: &PluginSwitches) -> Vec<(String, egui::Response)> {
    let painter = ui.painter().clone();
    if switches.is_empty() {
        ui.set_width(style::menu_width([
            style::header_width(&painter, label::NO_PLUGINS),
            Row::new(label::REFRESH).width(&painter),
        ]));
        style::status_line(ui, label::NO_PLUGINS, colour::TEXT_BACKDROP);
        return Vec::new();
    }
    let states: Vec<(String, Color32)> = switches.rows().map(|row| state_text(&row.state())).collect();
    let widest = [
        label::SWITCHING_ON,
        label::SWITCHING_OFF,
        label::SWITCH_FAILED,
        label::UNLISTED,
        "running",
        "disabled",
        "failed",
    ]
    .into_iter()
    .chain(states.iter().map(|(state, _)| state.as_str()))
    .max_by(|a, b| {
        let width = |text: &str| style::text_width(&painter, text, style::TEXT_SIZE);
        width(a).total_cmp(&width(b))
    })
    .unwrap_or_default();
    ui.set_width(style::menu_width(
        switches
            .rows()
            .map(|row| {
                Row::new(row.name())
                    .mark(Mark::Check(true))
                    .state(widest, colour::TEXT)
                    .width(&painter)
            })
            .chain([Row::new(label::REFRESH).width(&painter)]),
    ));
    let mut rows = Vec::with_capacity(switches.rows().len());
    for (row, (state, state_colour)) in switches.rows().zip(&states) {
        let mut switch = ui
            .push_id(("plugin-switch", row.name()), |ui| {
                style::row(
                    ui,
                    Row::new(row.name())
                        .mark(Mark::Check(row.on()))
                        .state(state, *state_colour),
                )
            })
            .inner;
        if switch.clicked() {
            switch.mark_changed();
        }
        if let Some(detail) = row.detail() {
            switch = switch.on_hover_text(detail);
        }
        rows.push((row.name().to_owned(), switch));
    }
    rows
}

/// What a plugin row's state column says, and in which colour.
fn state_text(state: &RowState) -> (String, Color32) {
    match state {
        RowState::Reported(state) => {
            let colour = match state.as_str() {
                "running" => colour::TEXT,
                "disabled" => colour::TEXT_BACKDROP,
                _ => colour::WARN,
            };
            (state.clone(), colour)
        }
        RowState::Pending { enabled } => (
            if *enabled {
                label::SWITCHING_ON
            } else {
                label::SWITCHING_OFF
            }
            .to_owned(),
            colour::TEXT_BACKDROP,
        ),
        RowState::Failed(_) => (label::SWITCH_FAILED.to_owned(), colour::ERROR),
        RowState::Unlisted => (label::UNLISTED.to_owned(), colour::TEXT_BACKDROP),
    }
}

/// Adds `line` to the log window's lines, dropping the oldest past [`LOG_LINES`].
fn push_line(log: &mut VecDeque<String>, line: String) {
    if log.len() == LOG_LINES {
        log.pop_front();
    }
    log.push_back(line);
}

/// How long a restarted session may take to add an output back.
const OUTPUT_BACK_PATIENCE: Duration = Duration::from_secs(10);

/// The renderer a session draws with, for the status line: its name, and how it was chosen when `auto` chose it.
fn renderer_label(renderer: Option<Renderer>, choice: RendererChoice) -> String {
    match (renderer, choice) {
        (Some(renderer), RendererChoice::Auto) => format!("{} ({})", renderer.label(), label::AUTOMATIC),
        (Some(renderer), _) => renderer.label().to_owned(),
        (None, _) => label::RENDERER_UNKNOWN.to_owned(),
    }
}

/// Starts the devkit's session again as `plan` says, drawing with `choice` ([`launch::start_with`]); its outputs at
/// `sizes` (pixels and scale, the first output's first) and the command the devkit was started with run in it. When
/// `choice` does not start, the choice in `plan` (what drew before) is started again.
fn restart_session(plan: &SessionPlan, choice: RendererChoice, sizes: &[((u32, u32), u32)]) -> Restarted {
    let mut notes = Vec::new();
    match start_session(plan, choice, sizes, &mut notes) {
        Ok((session, link, renderer)) => Restarted {
            started: Some((session, link, renderer, choice)),
            notes,
            failure: None,
        },
        Err(error) => {
            notes.push(format!("{} did not start the session: {error}", choice.label()));
            let previous = plan.choice;
            if previous == choice {
                return Restarted {
                    started: None,
                    notes,
                    failure: Some(format!("the session did not start with {}", choice.label())),
                };
            }
            match start_session(plan, previous, sizes, &mut notes) {
                Ok((session, link, renderer)) => Restarted {
                    started: Some((session, link, renderer, previous)),
                    notes,
                    failure: Some(format!(
                        "{} did not start the session (the log says why); back on {}",
                        choice.label(),
                        previous.label()
                    )),
                },
                Err(error) => {
                    notes.push(format!("{} did not start the session: {error}", previous.label()));
                    Restarted {
                        started: None,
                        notes,
                        failure: Some(format!(
                            "the session did not start with {}, nor again with {}",
                            choice.label(),
                            previous.label()
                        )),
                    }
                }
            }
        }
    }
}

/// One start of [`restart_session`]: the session, its first output at `sizes[0]` and the others added back, and the
/// command; what [`launch::start_with`] noted goes to `notes`.
fn start_session(
    plan: &SessionPlan,
    choice: RendererChoice,
    sizes: &[((u32, u32), u32)],
    notes: &mut Vec<String>,
) -> Result<(NestedSession, DevkitLink, Option<Renderer>), String> {
    let started = launch::start_with(&plan.options, choice)?;
    notes.extend(started.notes);
    let first = sizes.first().copied().unwrap_or((crate::DEFAULT_SIZE, 100));
    let (mut link, _) = crate::open(&started.session, first, plan.command.as_deref())?;
    for &((width, height), scale_percent) in sizes.iter().skip(1) {
        if let Err(error) = link.add_output(width, height, scale_percent, OUTPUT_BACK_PATIENCE) {
            notes.push(format!("a {width}x{height} output was not added back: {error}"));
        }
    }
    Ok((started.session, link, started.renderer))
}

/// A logical size as points. Output sides are at most 8192, which an `f32` holds exactly.
#[allow(clippy::cast_precision_loss)]
fn logical(side: u32) -> f32 {
    side as f32
}

/// One output's cast as the window shows it.
struct CastView {
    receiver: Arc<CastReceiver>,
    stats: CastStats,
    /// The frames the window showed in the last few seconds, for the stats panel.
    history: FrameHistory,
    /// How the last frame reached the window.
    path: Option<CastPath>,
}

/// How often a cast's frame rate and the window's cost per frame are worked out again.
const STATS_PERIOD: Duration = Duration::from_secs(2);

/// How often they are written to the log.
const STATS_LOG_PERIOD: Duration = Duration::from_secs(10);

/// What a cast's frames cost the window: how many arrived and how long uploading them took.
struct CastStats {
    since: Instant,
    frames: u32,
    busy: Duration,
    /// The last period's frames per second and milliseconds per frame.
    rate: Option<(f64, f64)>,
    logged: Instant,
}

impl CastStats {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            frames: 0,
            busy: Duration::ZERO,
            rate: None,
            logged: now,
        }
    }

    /// Counts a frame that took `busy` to upload at `now`; answers the period's rate when one ended and
    /// is due in the log.
    fn frame(&mut self, busy: Duration, now: Instant) -> Option<(f64, f64)> {
        self.frames = self.frames.saturating_add(1);
        self.busy += busy;
        let period = now.saturating_duration_since(self.since);
        if period < STATS_PERIOD {
            return None;
        }
        let frames = f64::from(self.frames);
        let rate = (frames / period.as_secs_f64(), self.busy.as_secs_f64() * 1000.0 / frames);
        self.rate = Some(rate);
        self.since = now;
        self.frames = 0;
        self.busy = Duration::ZERO;
        if now.saturating_duration_since(self.logged) >= STATS_LOG_PERIOD {
            self.logged = now;
            return Some(rate);
        }
        None
    }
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

/// A start of the session with another renderer, running on a thread of its own.
struct Restarting {
    choice: RendererChoice,
    done: Receiver<Restarted>,
}

/// What a restart came to.
struct Restarted {
    /// The new session, its link and its renderer, and the choice it was started with; `None` when no session
    /// started.
    started: Option<(NestedSession, DevkitLink, Option<Renderer>, RendererChoice)>,
    /// Lines for the log: the renderers tried, and why each one did not start.
    notes: Vec<String>,
    /// Why the renderer asked for is not the one drawing, when it is not.
    failure: Option<String>,
}

/// The devkit application: the session, its thread, and the windows.
struct Devkit {
    /// The session; `None` while a restart stops it and starts the next.
    session: Option<NestedSession>,
    /// How the session was started, when the devkit started it.
    plan: Option<SessionPlan>,
    /// What the session draws with, when the devkit knows.
    renderer: Option<Renderer>,
    restarting: Option<Restarting>,
    worker: Option<SessionWorker>,
    host: Option<HostInput>,
    flags: Arc<HostFlags>,
    updates: Receiver<Update>,
    outputs: Vec<DevkitOutput>,
    streams: BTreeMap<u64, CastView>,
    /// Each output's texture, by output number. It outlives the output's cast, so a restarted cast shows the old
    /// picture until its first frame.
    textures: BTreeMap<u64, CastTexture>,
    /// The textures of outputs that are gone, for the next new output: a native texture cannot be given back to
    /// egui's painter, so it is kept and reused rather than dropped.
    spare_textures: Vec<CastTexture>,
    /// Why the last texture could not be made, so the log says it once.
    texture_error: Option<String>,
    /// The EGL calls that import a cast's GPU buffer, when the window's display has them: then the casts take the
    /// session's GPU buffers.
    egl: Option<Egl>,
    windows: BTreeMap<u64, OutputWindow>,
    /// The plugin menu's rows.
    switches: PluginSwitches,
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
    /// The stats panel.
    panel: StatsPanel,
    /// How long the last egui pass took, in milliseconds (eframe's measure).
    ui_pass_ms: Option<f32>,
}

impl Devkit {
    fn new(
        creation: &eframe::CreationContext<'_>,
        session: NestedSession,
        link: DevkitLink,
        plan: Option<SessionPlan>,
        renderer: Option<Renderer>,
    ) -> Result<Self, String> {
        let ctx = creation.egui_ctx.clone();
        // eframe made its GL context current for this call, so the display a GPU buffer would be imported on is known
        // now, before the session thread connects the casts.
        let egl = Egl::load()
            .inspect_err(|reason| crate::log::info!("the casts take shared memory: {reason}"))
            .ok();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        // Ctrl with + and - belong to the session while the stream has the keyboard; the menu does not zoom.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let outputs = link.outputs();
        let (updates_in, updates) = std::sync::mpsc::channel();
        let worker = SessionWorker::spawn(link, ctx, updates_in, egl.is_some())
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
            session: Some(session),
            plan,
            renderer,
            restarting: None,
            worker: Some(worker),
            host,
            flags,
            updates,
            outputs,
            streams: BTreeMap::new(),
            textures: BTreeMap::new(),
            spare_textures: Vec::new(),
            texture_error: None,
            egl,
            windows: BTreeMap::new(),
            switches: PluginSwitches::default(),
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
            panel: StatsPanel::load(),
            ui_pass_ms: None,
        })
    }

    fn send(&self, command: SessionCommand) {
        if let Some(worker) = &self.worker {
            worker.send(command);
        }
    }

    /// A line of the devkit's own: logged on the console the session's programs log on (where a run from a terminal,
    /// or a script, reads it), and shown in the log window tagged `[devkit]`, in order with the session's lines.
    fn note(&mut self, text: String) {
        crate::log::info!("{text}");
        let line = format!("[devkit] {text}");
        match &self.session {
            Some(session) => session.log().push(line),
            None => push_line(&mut self.log, line),
        }
    }

    /// Takes what the session thread sent, a finished restart, and the log's new lines.
    fn drain(&mut self) {
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Outputs(outputs) => {
                    self.streams
                        .retain(|number, _| outputs.iter().any(|output| output.number == *number));
                    self.windows
                        .retain(|number, _| outputs.iter().any(|output| output.number == *number));
                    let gone: Vec<u64> = self
                        .textures
                        .keys()
                        .copied()
                        .filter(|number| !outputs.iter().any(|output| output.number == *number))
                        .collect();
                    for number in gone {
                        self.spare_textures.extend(self.textures.remove(&number));
                    }
                    self.outputs = outputs;
                }
                Update::Cast { number, receiver } => {
                    // The output's texture stays until the new stream's first frame replaces it.
                    let now = Instant::now();
                    self.streams.insert(
                        number,
                        CastView {
                            receiver,
                            stats: CastStats::new(now),
                            history: FrameHistory::new(now),
                            path: None,
                        },
                    );
                }
                Update::Plugins(rows) => self.switches.report(rows),
                Update::PluginWritten { name, enabled, result } => self.switches.written(&name, enabled, result),
                Update::InputReady(ready) => self.input_ready = ready,
                Update::Message(text) => {
                    self.note(text.clone());
                    self.status = text;
                }
                Update::Ended(reason) => {
                    // A restart stops the session on purpose: its end is not news.
                    if self.restarting.is_none() {
                        self.note(format!("the session connection ended: {reason}"));
                        self.ended = Some(reason);
                    }
                }
            }
        }
        self.finish_restart();
        // A switch the session has not applied in time fails (the window repaints while one is pending).
        self.switches.expire(Instant::now());
        if let Some(session) = &self.session {
            let (lines, total) = session.log().since(self.log_seen);
            self.log_seen = total;
            for line in lines {
                push_line(&mut self.log, line);
            }
        }
    }

    /// Starts the session again drawing with `choice` ([`launch::start_with`]), on a thread of its own: the session
    /// thread lets go of the session, the session is stopped, and the next one is started at the outputs' sizes with
    /// the command the devkit was started with. When `choice` does not start, the choice before it is started again.
    fn restart(&mut self, choice: RendererChoice, ctx: &egui::Context) {
        let Some(plan) = self.plan.clone() else {
            return;
        };
        if self.restarting.is_some() {
            return;
        }
        let sizes: Vec<((u32, u32), u32)> = self
            .outputs
            .iter()
            .map(|output| {
                (
                    output.pixels().unwrap_or((output.width, output.height)),
                    output.scale_percent(),
                )
            })
            .collect();
        if let Some(worker) = &self.worker
            && !worker.detach()
        {
            self.note("the session thread did not let go of the session in time".to_owned());
        }
        // What the old session wrote last is kept; the next one's log starts at its first line.
        if let Some(session) = &self.session {
            let (lines, _) = session.log().since(self.log_seen);
            for line in lines {
                push_line(&mut self.log, line);
            }
        }
        self.log_seen = 0;
        let old = self.session.take();
        self.streams.clear();
        // The next session's outputs start from a blank window, not the old session's last picture.
        self.spare_textures
            .extend(std::mem::take(&mut self.textures).into_values());
        self.input_ready = false;
        let (sender, done) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("devkit-restart".to_owned())
            .spawn(move || {
                drop(old);
                let _ = sender.send(restart_session(&plan, choice, &sizes));
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => {
                self.status = format!("{}{}…", label::RESTARTING, choice.label());
                self.note(self.status.clone());
                self.restarting = Some(Restarting { choice, done });
            }
            Err(error) => {
                self.status = format!("the session could not be started again: {error}");
                self.ended = Some(self.status.clone());
            }
        }
    }

    /// Takes a finished restart: the new session goes to the session thread, or the failure is shown.
    fn finish_restart(&mut self) {
        let Some(restarting) = &self.restarting else {
            return;
        };
        let restarted = match restarting.done.try_recv() {
            Ok(restarted) => restarted,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Restarted {
                started: None,
                notes: Vec::new(),
                failure: Some("the restart thread ended without a session".to_owned()),
            },
        };
        let asked = restarting.choice;
        self.restarting = None;
        for note in restarted.notes {
            self.note(note);
        }
        match restarted.started {
            Some((session, link, renderer, choice)) => {
                self.session = Some(session);
                self.renderer = renderer;
                if let Some(plan) = &mut self.plan {
                    plan.choice = choice;
                }
                self.ended = None;
                if let Some(worker) = &self.worker {
                    worker.attach(link);
                }
                self.status = match &restarted.failure {
                    Some(failure) => failure.clone(),
                    None => format!("drawing with {}", renderer_label(renderer, asked)),
                };
            }
            None => {
                let failure = restarted
                    .failure
                    .unwrap_or_else(|| "the session did not start again".to_owned());
                self.status.clone_from(&failure);
                self.ended = Some(failure);
            }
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
        // The devkit's own shortcut, from any output's window (the key reader keeps it from the session).
        if ui.input_mut(|input| input.consume_shortcut(&STATS_SHORTCUT)) {
            self.panel.toggle();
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
                // The button takes the keyboard from the stream: keys stay the menu's (its arrows move through it)
                // while it is open.
                button.request_focus();
                self.send(SessionCommand::RefreshPlugins);
            }
            actions_menu(&button).show(|ui| self.menu(ui, &output));
        }
        let keyboard = egui::CentralPanel::default()
            .frame(framed(frame))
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
        egui::CentralPanel::default().frame(framed(frame)).show(ui, |ui| {
            egui::Frame::central_panel(ui.style()).show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.log_view(ui);
            });
        });
        resize_edges(ui, frame);
    }

    /// The menu the title bar's menu button opens ([`actions_menu_ui`]): the session's actions, then the output's, the
    /// cast's and the input's state.
    fn menu(&mut self, ui: &mut egui::Ui, output: &DevkitOutput) {
        let number = output.number;
        let mut status = Vec::new();
        let cast = self
            .streams
            .get(&number)
            .and_then(|stream| stream.stats.rate)
            .map(|(fps, ms)| format!("  · {fps:.0} frames/s, {ms:.1} ms each"))
            .unwrap_or_default();
        status.push((
            format!(
                "{}  {} px  scale {:.2}  {} × {} at {}, {}{cast}",
                output.connector, output.mode, output.scale, output.width, output.height, output.x, output.y
            ),
            colour::TEXT_BACKDROP,
        ));
        status.push((
            if self.input_ready {
                label::INPUT_READY
            } else {
                label::INPUT_NOT_CONNECTED
            }
            .to_owned(),
            colour::TEXT_BACKDROP,
        ));
        if self.grab {
            status.push((
                if self.flags.grab_active.load(Ordering::Relaxed) {
                    label::SHORTCUTS_GRABBED
                } else {
                    label::SHORTCUTS_NOT_GRABBED
                }
                .to_owned(),
                colour::TEXT_BACKDROP,
            ));
        }
        if let Some(failure) = self.streams.get(&number).and_then(|stream| stream.receiver.failure()) {
            status.push((failure, colour::WARN));
        }
        if let Some(reason) = &self.ended {
            status.push((format!("session gone: {reason}"), colour::ERROR));
        } else if !self.status.is_empty() {
            status.push((self.status.clone(), colour::TEXT));
        }
        let mut model = MenuModel {
            output,
            removable: self.outputs.len() > 1,
            can_grab: self.flags.can_grab.load(Ordering::Relaxed),
            grab: self.grab,
            touch: &mut self.touch,
            command_line: &mut self.command_line,
            switches: &self.switches,
            choice: self.plan.as_ref().map(|plan| plan.choice),
            renderer: self.renderer,
            restarting: self.restarting.is_some(),
            show_log: &mut self.show_log,
            show_stats: self.panel.is_open(),
            status,
            measured_status: 2,
        };
        let actions = actions_menu_ui(ui, &mut model);
        let pixels = output.pixels().unwrap_or((output.width, output.height));
        for action in actions {
            match action {
                MenuAction::AddOutput => self.send(SessionCommand::AddOutput {
                    width: pixels.0,
                    height: pixels.1,
                    scale_percent: output.scale_percent(),
                }),
                MenuAction::RemoveOutput => self.send(SessionCommand::RemoveOutput(number)),
                MenuAction::Resize {
                    width,
                    height,
                    scale_percent,
                } => self.send(SessionCommand::Resize {
                    number,
                    width,
                    height,
                    scale_percent,
                }),
                MenuAction::Grab(grab) => {
                    self.grab = grab;
                    self.flags.grab.store(grab, Ordering::Relaxed);
                }
                MenuAction::Run => self.launch(),
                MenuAction::TogglePlugin(name) => self.toggle_plugin(&name),
                MenuAction::RefreshPlugins => self.send(SessionCommand::RefreshPlugins),
                MenuAction::Renderer(choice) => {
                    let ctx = ui.ctx().clone();
                    self.restart(choice, &ctx);
                }
                MenuAction::Reload => self.send(SessionCommand::Reload),
                MenuAction::Screenshot => self.send(SessionCommand::Screenshot),
                MenuAction::ShowStats(open) => {
                    if open != self.panel.is_open() {
                        self.panel.toggle();
                    }
                }
            }
        }
    }

    /// Flips plugin `name`'s switch: its row shows the wanted state at once, pending, and the session thread writes
    /// it to `config.kdl` (the window never waits for the file or the session).
    fn toggle_plugin(&mut self, name: &str) {
        if let Some(enabled) = self.switches.toggle(name, Instant::now()) {
            self.send(SessionCommand::SetPlugin {
                name: name.to_owned(),
                enabled,
            });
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

    /// Brings each cast's newest frame into its output's texture: a frame in shared memory is uploaded, one in a GPU
    /// buffer is copied on the GPU ([`CastTexture::import`]) and its buffer released to the session. It runs in the
    /// root window's `ui`, where eframe has made the GL context current, before any window paints.
    fn upload_frames(&mut self, frame: &mut eframe::Frame) {
        /// A frame as it arrived.
        enum Taken {
            Shared(gnoblin_devkit::stream::CastFrame),
            Gpu(gnoblin_devkit::stream::GpuFrame),
        }
        let mut lines = Vec::new();
        for (&number, stream) in &mut self.streams {
            let taken = match stream.receiver.take_gpu_frame() {
                Some(gpu) => Taken::Gpu(gpu),
                None => match stream.receiver.take_frame() {
                    Some(cast) => Taken::Shared(cast),
                    None => continue,
                },
            };
            let texture = match self.textures.entry(number) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let made = match self.spare_textures.pop() {
                        Some(texture) => Ok(texture),
                        None => CastTexture::new(frame),
                    };
                    match made {
                        Ok(texture) => entry.insert(texture),
                        Err(reason) => {
                            if let Taken::Gpu(gpu) = &taken {
                                stream.receiver.release(gpu.sequence);
                            }
                            if self.texture_error.as_deref() != Some(reason.as_str()) {
                                lines.push(format!("an output's cast cannot be shown: {reason}"));
                                self.texture_error = Some(reason);
                            }
                            continue;
                        }
                    }
                }
            };
            let began = Instant::now();
            let (width, height, how) = match &taken {
                Taken::Shared(cast) => {
                    texture.upload(cast);
                    stream.path = Some(CastPath::Shared);
                    (cast.width, cast.height, "upload")
                }
                Taken::Gpu(gpu) => {
                    let copied = match &self.egl {
                        Some(egl) => texture.import(egl, gpu),
                        None => Err("the window imports no GPU buffer".to_owned()),
                    };
                    // The copy is submitted, or did not happen: the session may draw into the buffer again.
                    stream.receiver.release(gpu.sequence);
                    if let Err(reason) = copied
                        && self.texture_error.as_deref() != Some(reason.as_str())
                    {
                        lines.push(format!("an output's GPU frame cannot be shown: {reason}"));
                        self.texture_error = Some(reason);
                    }
                    stream.path = Some(CastPath::Gpu);
                    (gpu.width, gpu.height, "copy on the GPU")
                }
            };
            let now = Instant::now();
            stream.history.record(now, now - began, stream.receiver.frames());
            if let Some((fps, ms)) = stream.stats.frame(now - began, now) {
                let connector = self
                    .outputs
                    .iter()
                    .find(|output| output.number == number)
                    .map_or("", |output| output.connector.as_str());
                lines.push(format!(
                    "{connector} cast: {fps:.1} frames/s at {width}x{height}, {ms:.2} ms a frame to {how}"
                ));
            }
        }
        for line in lines {
            self.note(line);
        }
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
        painter.rect_filled(area, 0.0, Color32::BLACK);
        match (self.streams.contains_key(&number), self.textures.get(&number)) {
            (true, Some(texture)) => {
                painter.image(
                    texture.id(),
                    image,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            (true, None) => waiting(&painter, area, "Waiting for the output's first frame"),
            (false, _) if self.restarting.is_some() => waiting(&painter, area, &self.status),
            (false, _) => waiting(&painter, area, "Starting the output's screen cast"),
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

    /// Sends what the pointer did over the stream this frame. A press over the menu, the stats panel or a resizing edge
    /// stays the devkit's, and so does motion over the menu or the panel unless a press on the stream is held.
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
                    if (!image.contains(pos) || !hovered) && !captured {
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
        let Some(session) = &self.session else {
            return;
        };
        self.status = match session.launch(&line) {
            Ok(pid) => format!("launched `{line}` (pid {pid})"),
            Err(error) => format!("`{line}` could not be run: {error}"),
        };
    }

    /// The stats panel over the first output's window, while it is open; its state is kept either way.
    fn stats_panel(&mut self, ctx: &egui::Context) {
        if !self.panel.is_open() {
            if let Some(line) = self.panel.keep(ctx) {
                self.note(line);
            }
            return;
        }
        let renderer = renderer_label(
            self.renderer,
            self.plan.as_ref().map_or(RendererChoice::Config, |plan| plan.choice),
        );
        let outputs = self
            .outputs
            .iter()
            .map(|output| {
                let stream = self.streams.get(&output.number);
                OutputView {
                    connector: &output.connector,
                    mode: &output.mode,
                    scale: output.scale,
                    logical: (output.width, output.height),
                    path: stream.and_then(|stream| stream.path),
                    history: stream.map(|stream| &stream.history),
                }
            })
            .collect();
        let view = PanelView {
            renderer: &renderer,
            outputs,
            ui_pass_ms: self.ui_pass_ms,
            session_root: self.session.as_ref().and_then(NestedSession::pid),
            now: Instant::now(),
        };
        let failure = self.panel.show(ctx, &view);
        if let Some(line) = failure {
            self.note(line);
        }
    }
}

impl eframe::App for Devkit {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.ui_pass_ms = frame.info().cpu_usage.map(|seconds| seconds * 1000.0);
        self.drain();
        self.upload_frames(frame);
        if self.switches.any_pending() {
            ui.ctx().request_repaint_after(SWITCH_POLL);
        }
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
            egui::CentralPanel::default().frame(framed(frame)).show(ui, |ui| {
                egui::Frame::central_panel(ui.style()).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.label(self.ended.as_deref().unwrap_or("The session has no output"));
                });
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
        self.stats_panel(&ctx);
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
            let builder = window_builder(&title(&output), initial);
            keyboard |= ctx.show_viewport_immediate(viewport, builder, |ui, _| self.window(ui, viewport, number));
        }
        if self.show_log {
            let builder = window_builder(label::LOG_TITLE, Vec2::new(720.0, 360.0));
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

/// The glyphs of the title bar's buttons: plain lines [`GLYPH`] points square, after the old nested session's window.
#[derive(Clone, Copy)]
enum Icon {
    Menu,
    Minimise,
    Maximise,
    Restore,
    Close,
}

/// The hit area of the title bar's button `index` places in from the right (0 is close, 1 maximise, 2 minimise, 3 the
/// menu): [`BAR_BUTTON`] wide and as high as `bar`, round a glyph whose centre is [`CLOSE_CENTRE`] in from the bar's
/// right edge for the close button and [`BAR_BUTTON`] further left for each next one.
fn bar_slot(bar: Rect, index: u8) -> Rect {
    let centre = Pos2::new(bar.max.x - CLOSE_CENTRE - BAR_BUTTON * f32::from(index), bar.center().y);
    Rect::from_center_size(centre, Vec2::new(BAR_BUTTON, bar.height()))
}

/// The title line: `title`, then `subtitle` (dimmer, after a dash) when given, in [`TITLE_SIZE`] text on one row no
/// wider than `width`, cut with an ellipsis when it does not fit.
fn title_job(title: &str, subtitle: Option<&str>, colour: Color32, width: f32) -> egui::text::LayoutJob {
    let font = egui::FontId::proportional(TITLE_SIZE);
    let mut job =
        egui::text::LayoutJob::single_section(title.to_owned(), egui::TextFormat::simple(font.clone(), colour));
    if let Some(subtitle) = subtitle {
        job.append(
            &format!("{}{subtitle}", label::SUBTITLE_SEPARATOR),
            0.0,
            egui::TextFormat::simple(font, colour.gamma_multiply(0.6)),
        );
    }
    job.wrap = egui::text::TextWrapping {
        max_width: width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

/// A window's title bar, which fills `ui`: the title (and `subtitle` after it, when given) centred, and at the right the
/// menu button when `menu` is set, then the minimise, maximise and close buttons. Dragging the bar moves the window and
/// a double click maximises or restores it, except from a resizing edge of `frame`. Answers the menu button's response.
fn title_bar(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    frame: Option<Rect>,
    menu: bool,
) -> Option<egui::Response> {
    let bar = ui.max_rect();
    let ctx = ui.ctx().clone();
    let (maximized, focused, press) = ui.input(|input| {
        let viewport = input.viewport();
        (
            viewport.maximized.unwrap_or(false),
            viewport.focused.unwrap_or(true),
            input.pointer.press_origin(),
        )
    });
    let fg = if focused { colour::TEXT } else { colour::TEXT_BACKDROP };
    let painter = ui.painter().clone();
    painter.rect_filled(bar, 0.0, colour::FRAME);
    let drag = ui.interact(bar, ui.scope_id().with("title-bar-drag"), Sense::click_and_drag());
    let from_edge = press.is_some_and(|pos| frame.is_some_and(|frame| edge_at(frame, pos).is_some()));
    if !from_edge && drag.double_clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    } else if !from_edge && drag.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if bar_button(ui, bar, 0, Icon::Close, fg, label::CLOSE).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    let (icon, hint) = if maximized {
        (Icon::Restore, label::RESTORE)
    } else {
        (Icon::Maximise, label::MAXIMISE)
    };
    if bar_button(ui, bar, 1, icon, fg, hint).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }
    if bar_button(ui, bar, 2, Icon::Minimise, fg, label::MINIMISE).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }
    let menu = menu.then(|| bar_button(ui, bar, 3, Icon::Menu, fg, label::MENU_HINT));
    // The title is centred on the bar, between margins as wide as the buttons on the right.
    let margin = bar.max.x - bar_slot(bar, 3).min.x;
    let room = Rect::from_min_max(
        Pos2::new(bar.min.x + margin, bar.min.y),
        Pos2::new(bar.max.x - margin, bar.max.y),
    );
    let galley = painter.layout_job(title_job(title, subtitle, fg, room.width().max(0.0)));
    let at = egui::Align2::CENTER_CENTER
        .anchor_size(bar.center(), galley.size())
        .min
        .round();
    painter.with_clip_rect(room).galley(at, galley, fg);
    menu
}

/// The title bar's button in slot `index` of `bar` ([`bar_slot`]): its glyph, and a faint highlight of its whole area
/// under the pointer.
fn bar_button(ui: &mut egui::Ui, bar: Rect, index: u8, icon: Icon, fg: Color32, hint: &str) -> egui::Response {
    let rect = bar_slot(bar, index);
    let response = ui.interact(rect, ui.scope_id().with(("bar-button", index)), Sense::click());
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, 0.0, colour::PRESSED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, colour::HOVER);
    }
    paint_icon(ui.painter(), rect.center(), icon, fg);
    response.on_hover_text(hint)
}

/// Draws a button's glyph, [`GLYPH`] points square, round `centre`, in lines [`GLYPH_LINE`] wide.
fn paint_icon(painter: &egui::Painter, centre: Pos2, icon: Icon, colour: Color32) {
    let half = GLYPH / 2.0;
    let at = |x: f32, y: f32| centre + Vec2::new(x, y);
    // A bar from (x0, y0) to (x1, y1), filled: crisp at whole points.
    let fill = |x0: f32, y0: f32, x1: f32, y1: f32| {
        painter.rect_filled(Rect::from_min_max(at(x0, y0), at(x1, y1)), 0.0, colour);
    };
    match icon {
        Icon::Menu => {
            // ≡: three bars, at the top, the middle and the bottom of the glyph.
            for top in [-half, -GLYPH_LINE / 2.0, half - GLYPH_LINE] {
                fill(-half, top, half, top + GLYPH_LINE);
            }
        }
        Icon::Minimise => fill(-half, half - GLYPH_LINE, half, half),
        Icon::Maximise => {
            let square = Rect::from_center_size(centre, Vec2::splat(GLYPH));
            painter.rect_stroke(
                square,
                0.0,
                egui::Stroke::new(GLYPH_LINE, colour),
                egui::StrokeKind::Inside,
            );
        }
        Icon::Restore => {
            // Two windows, the front one at the bottom left and the top and right edges of the one behind it.
            let front = GLYPH - 2.0;
            let square = Rect::from_min_size(at(-half, half - front), Vec2::splat(front));
            painter.rect_stroke(
                square,
                0.0,
                egui::Stroke::new(GLYPH_LINE, colour),
                egui::StrokeKind::Inside,
            );
            fill(half - front, -half, half, -half + GLYPH_LINE);
            fill(half - GLYPH_LINE, -half, half, front - half);
        }
        Icon::Close => {
            // The diagonals' ends sit a quarter of a line inside the square, so the antialiased lines just fill it.
            let reach = half - GLYPH_LINE / 4.0;
            let stroke = egui::Stroke::new(GLYPH_LINE * 0.8, colour);
            painter.line_segment([at(-reach, -reach), at(reach, reach)], stroke);
            painter.line_segment([at(reach, -reach), at(-reach, reach)], stroke);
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
        // The title's overflow mark.
        texts.push("…".to_owned());
        texts.extend(RendererChoice::ALL.map(|choice| choice.label().to_owned()));
        texts.push(renderer_label(Some(Renderer::Vulkan), RendererChoice::Auto));
        texts.push("  · 60 frames/s, 1.2 ms each".to_owned());
        texts.extend(crate::panel::label::ALL.iter().map(|text| (*text).to_owned()));
        texts.push(format!("{} · 100 %", size_label(1280, 800)));
        texts.push(format!("12/12{}", label::PLUGINS_ON));
        texts.push("59.9 fps · interval 16.7 / 17.9 / 33.4 ms".to_owned());
        texts.push("–".to_owned());
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            let font = egui::FontId::new(14.0, family);
            for text in &texts {
                let missing: String = text.chars().filter(|&c| !installed.has_glyph(&font, c)).collect();
                assert!(missing.is_empty(), "{font:?} has no glyph for {missing:?} in {text:?}");
            }
        }
    }

    /// The old nested session window (Kieran's reference, at scale 1): a 32-pixel bar; 10-pixel glyphs whose centres
    /// are 18 pixels in from the right edge for close and 36 apart; the title "Gnoblin session (NESTED-2)" 175 pixels
    /// wide, centred on the bar.
    #[test]
    fn the_title_bar_has_the_old_nested_windows_measures() {
        let bar = Rect::from_min_size(Pos2::ZERO, Vec2::new(1608.0, TITLE_BAR));
        assert_eq!(TITLE_BAR, 32.0);
        let centres: Vec<Pos2> = (0..4).map(|index| bar_slot(bar, index).center()).collect();
        assert_eq!(
            centres,
            vec![
                Pos2::new(1590.0, 16.0),
                Pos2::new(1554.0, 16.0),
                Pos2::new(1518.0, 16.0),
                Pos2::new(1482.0, 16.0),
            ],
            "close, maximise, minimise, menu"
        );
        for index in 0..4 {
            let slot = bar_slot(bar, index);
            assert_eq!(slot.height(), TITLE_BAR, "a button's highlight fills the bar's height");
            assert!(slot.max.x <= bar.max.x);
        }
        assert_eq!(GLYPH, 10.0);
        assert_eq!(border(), 4.0);
        assert_eq!(colour::FRAME, Color32::from_rgb(45, 45, 48));

        let mut fonts = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), fonts());
        let galley =
            fonts
                .with_pixels_per_point(1.0)
                .layout_job(title_job(&title_for("NESTED-2"), None, colour::TEXT, 1000.0));
        let width = galley.size().x;
        assert!(
            (width - 175.0).abs() <= 8.0,
            "the title is {width} points wide, the reference's 175"
        );
        assert_eq!(galley.rows.len(), 1);

        let cut = fonts.with_pixels_per_point(1.0).layout_job(title_job(
            &title_for("NESTED-2"),
            Some("session gone: the connection broke"),
            colour::TEXT,
            120.0,
        ));
        assert_eq!(cut.rows.len(), 1, "a long title stays on one row");
        assert!(cut.size().x <= 120.5, "and is cut to the room: {}", cut.size().x);
    }

    #[test]
    fn every_window_carries_the_nested_sessions_app_id_and_the_desktop_entry_matches_it() {
        assert_eq!(APP_ID, "org.gnoblin.Session");
        for builder in [
            window_builder(&title_for("NESTED-2"), Vec2::new(1288.0, 756.0)),
            window_builder(label::LOG_TITLE, Vec2::new(720.0, 360.0)),
        ] {
            assert_eq!(builder.app_id.as_deref(), Some(APP_ID));
        }
        // GNOME matches the app id to a desktop entry of that name; its StartupWMClass says the same.
        let entry =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../packaging/session/{APP_ID}.desktop"));
        let text = std::fs::read_to_string(&entry).unwrap_or_else(|error| panic!("{}: {error}", entry.display()));
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.contains(&format!("StartupWMClass={APP_ID}").as_str()), "{text}");
        assert!(lines.contains(&"Exec=@PREFIX@/bin/gnoblin-devkit"), "{text}");
    }

    fn plugin(name: &str, state: &str) -> gnoblin_client::wire::PluginRow {
        gnoblin_client::wire::PluginRow {
            name: name.to_owned(),
            state: state.to_owned(),
            source: "bundled".to_owned(),
            path: String::new(),
            generation: 0,
            error: String::new(),
            status: String::new(),
        }
    }

    /// What one frame of the menu showed.
    struct MenuFrame {
        button: Rect,
        open: bool,
        /// Each row's plugin, its switch's id, place and state.
        rows: Vec<(String, egui::Id, Rect, bool)>,
    }

    /// Runs one frame of a menu button and its actions menu holding the plugin rows, as a title bar's, with `events`;
    /// flips the switch the frame's click changed, as the window does.
    fn menu_frame(ctx: &egui::Context, switches: &mut PluginSwitches, events: Vec<egui::Event>) -> MenuFrame {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events,
            ..egui::RawInput::default()
        };
        let mut shown = MenuFrame {
            button: Rect::NOTHING,
            open: false,
            rows: Vec::new(),
        };
        let mut changed = None;
        let mut output = ctx.run_ui(input, |ui| {
            ui.add_space(20.0);
            let button = ui.button(label::MENU_HINT);
            shown.button = button.rect;
            let menu = actions_menu(&button).show(|ui| plugin_menu(ui, switches));
            shown.open = menu.is_some();
            let rows = menu.map(|menu| menu.inner).unwrap_or_default();
            changed = rows
                .iter()
                .find(|(_, switch)| switch.changed())
                .map(|(name, _)| name.clone());
            shown.rows = rows
                .iter()
                .map(|(name, switch)| (name.clone(), switch.id, switch.rect, switches.row(name).unwrap().on()))
                .collect();
        });
        // Nothing paints here: the font atlas's uploads are dropped.
        output.textures_delta.clear();
        if let Some(name) = changed {
            switches.toggle(&name, Instant::now());
        }
        shown
    }

    /// A press and a release at `at`, over two frames.
    fn click(ctx: &egui::Context, switches: &mut PluginSwitches, at: Pos2) -> MenuFrame {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        menu_frame(ctx, switches, vec![egui::Event::PointerMoved(at), button(true)]);
        menu_frame(ctx, switches, vec![button(false)])
    }

    /// Each row's plugin, id and place: what must not change.
    fn layout(frame: &MenuFrame) -> Vec<(String, egui::Id, Rect)> {
        frame
            .rows
            .iter()
            .map(|(name, id, rect, _)| (name.clone(), *id, *rect))
            .collect()
    }

    #[test]
    fn a_switch_and_a_list_refresh_keep_the_menu_open_and_every_row_in_its_place() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        let mut switches = PluginSwitches::default();
        switches.report(vec![
            plugin("window-menu", "running"),
            plugin("dock", "running"),
            plugin("launcher", "disabled"),
        ]);
        let first = menu_frame(&ctx, &mut switches, Vec::new());
        assert!(!first.open);
        click(&ctx, &mut switches, first.button.center());
        menu_frame(&ctx, &mut switches, Vec::new());
        let before = menu_frame(&ctx, &mut switches, Vec::new());
        assert!(before.open, "the menu button opens the menu");
        let names: Vec<&str> = before.rows.iter().map(|row| row.0.as_str()).collect();
        assert_eq!(names, ["dock", "launcher", "window-menu"], "alphabetical");

        let dock = before.rows[0].2.center();
        let after_click = click(&ctx, &mut switches, dock);
        assert!(after_click.open, "a switch keeps the menu open");
        let after = menu_frame(&ctx, &mut switches, Vec::new());
        assert!(after.open);
        assert_eq!(
            layout(&after),
            layout(&before),
            "a switch moves no row and changes no id"
        );
        assert!(!after.rows[0].3, "the switch shows off at once");
        assert_eq!(
            switches.row("dock").unwrap().state(),
            RowState::Pending { enabled: false }
        );

        // The session lists the plugins in another order, the switched one still running, then switched.
        for list in [
            vec![
                plugin("window-menu", "running"),
                plugin("launcher", "disabled"),
                plugin("dock", "running"),
            ],
            vec![plugin("launcher", "disabled"), plugin("window-menu", "running")],
            vec![
                plugin("launcher", "disabled"),
                plugin("dock", "disabled"),
                plugin("window-menu", "running"),
            ],
        ] {
            switches.report(list);
            let refreshed = menu_frame(&ctx, &mut switches, Vec::new());
            assert!(refreshed.open, "a new list keeps the menu open");
            assert_eq!(layout(&refreshed), layout(&before), "a new list moves no row");
            assert!(!refreshed.rows[0].3, "and does not flick the switch back");
        }
        assert_eq!(
            switches.row("dock").unwrap().state(),
            RowState::Reported("disabled".to_owned())
        );

        // A click outside closes it, from the next frame on.
        click(&ctx, &mut switches, Pos2::new(700.0, 550.0));
        let closed = menu_frame(&ctx, &mut switches, Vec::new());
        assert!(!closed.open, "a click outside closes it");
    }

    /// An output for the menu's tests.
    fn test_output() -> DevkitOutput {
        DevkitOutput {
            number: 1,
            object: gnoblin_model::ObjectId::new(4),
            connector: "HEADLESS-1".to_owned(),
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
            scale: 1.0,
            mode: "1280x800@60.000".to_owned(),
        }
    }

    /// A plugin with a name longer than any menu is wide.
    const LONG_PLUGIN: &str =
        "a-plugin-with-a-name-so-long-that-no-menu-could-ever-be-wide-enough-to-hold-it-on-one-line-whole";

    /// A status line longer than any menu is wide.
    const LONG_STATUS: &str = "launched `foot --config /home/someone/a/very/long/path/to/a/config/file/that/goes/on/and/on/foot.ini --title another-long-title` (pid 424242)";

    /// Each text drawn in a frame: the text, where it is, its rows and whether it was cut.
    fn texts(output: &egui::FullOutput) -> Vec<(String, Rect, usize, bool)> {
        fn walk(shape: &egui::Shape, found: &mut Vec<(String, Rect, usize, bool)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, found)),
                // An empty field draws an empty text, which has no place.
                egui::Shape::Text(text) if !text.galley.text().is_empty() => found.push((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect(),
                    text.galley.rows.len(),
                    text.galley.elided,
                )),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut found);
        }
        found
    }

    /// Runs frames of a menu button whose menu is held open and holds `content`, at `pixels_per_point`; answers the
    /// last frame's menu rectangle and the texts drawn in it.
    fn open_menu(
        pixels_per_point: f32,
        mut content: impl FnMut(&mut egui::Ui),
    ) -> (Rect, Vec<(String, Rect, usize, bool)>) {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        ctx.set_pixels_per_point(pixels_per_point);
        let mut menu = Rect::NOTHING;
        let mut drawn = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    ui.add_space(1000.0);
                    let button = ui.button(label::MENU_HINT);
                    if let Some(shown) = actions_menu(&button).open(true).show(|ui| content(ui)) {
                        menu = shown.response.rect;
                    }
                });
            });
            drawn = texts(&output);
            output.textures_delta.clear();
        }
        drawn.retain(|(text, ..)| text != label::MENU_HINT);
        (menu, drawn)
    }

    /// Checks that every text of a menu is on one line and inside the menu, and that only `cut` texts were cut.
    fn assert_fits(name: &str, scale: f32, menu: Rect, drawn: &[(String, Rect, usize, bool)], cut: &[&str]) {
        assert!(menu.is_positive(), "{name} at {scale}: the menu is shown");
        assert!(
            menu.width() <= style::MAX_MENU_WIDTH + 2.0 * f32::from(style::MENU_MARGIN.left) + 2.0,
            "{name} at {scale}: {} points wide",
            menu.width()
        );
        assert!(!drawn.is_empty(), "{name} at {scale}: nothing drawn");
        let inside = menu.shrink(1.0).expand(0.5);
        for (text, rect, rows, elided) in drawn {
            assert_eq!(*rows, 1, "{name} at {scale}: {text:?} wraps");
            assert!(
                inside.contains_rect(*rect),
                "{name} at {scale}: {text:?} at {rect:?} is outside the menu {menu:?}"
            );
            // A cut galley keeps its whole text; only the long ones are cut.
            let expected = cut.contains(&text.as_str());
            assert_eq!(
                *elided, expected,
                "{name} at {scale}: {text:?} cut {elided}, expected {expected}"
            );
        }
    }

    #[test]
    fn every_menu_is_as_wide_as_its_rows_and_no_row_wraps_or_leaves_it_at_scale_one_and_two() {
        let output = test_output();
        let mut switches = PluginSwitches::default();
        switches.report(vec![
            plugin("window-menu", "running"),
            plugin("notification-toasts", "disabled"),
            plugin(LONG_PLUGIN, "failed"),
        ]);
        switches.toggle("window-menu", Instant::now());
        for scale in [1.0, 2.0] {
            let (mut touch, mut log, mut command) = (false, true, String::new());
            let (menu, drawn) = open_menu(scale, |ui| {
                let mut model = MenuModel {
                    output: &output,
                    removable: false,
                    can_grab: true,
                    grab: true,
                    touch: &mut touch,
                    command_line: &mut command,
                    switches: &switches,
                    choice: Some(RendererChoice::Config),
                    renderer: Some(Renderer::Software),
                    restarting: false,
                    show_log: &mut log,
                    show_stats: true,
                    status: vec![
                        (
                            "HEADLESS-1  1280x800@60.000 px  scale 1.00".to_owned(),
                            colour::TEXT_BACKDROP,
                        ),
                        (LONG_STATUS.to_owned(), colour::TEXT),
                    ],
                    measured_status: 1,
                };
                actions_menu_ui(ui, &mut model);
            });
            assert_fits("the actions menu", scale, menu, &drawn, &[LONG_STATUS]);
            for row in [
                label::SHOW_STATS,
                label::STATS_SHORTCUT,
                label::COMMAND_HINT,
                "Software",
            ] {
                assert!(
                    drawn.iter().any(|(text, ..)| text == row),
                    "{row:?} is drawn whole at {scale}"
                );
            }

            let (menu, drawn) = open_menu(scale, |ui| {
                size_menu(ui, &output);
            });
            assert_fits("Size", scale, menu, &drawn, &[]);

            let (menu, drawn) = open_menu(scale, |ui| {
                plugin_menu(ui, &switches);
                style::separator(ui);
                style::row(ui, Row::new(label::REFRESH));
            });
            assert_fits("Plugins", scale, menu, &drawn, &[LONG_PLUGIN]);
            assert!(
                drawn.iter().any(|(text, ..)| text == label::SWITCHING_OFF),
                "the pending switch's state is drawn whole"
            );

            let (menu, drawn) = open_menu(scale, |ui| {
                renderer_menu(ui, RendererChoice::Config, Some(Renderer::Software));
            });
            assert_fits("Renderer", scale, menu, &drawn, &[]);
            assert!(
                drawn.iter().any(|(text, ..)| text == "Software"),
                "the resolved renderer beside its choice"
            );
        }
    }

    #[test]
    fn the_arrow_keys_walk_the_menu_and_enter_picks_a_row() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        let output = test_output();
        let switches = PluginSwitches::default();
        let (mut touch, mut log, mut command) = (false, false, String::new());
        let key = |key: egui::Key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut frame = |events: Vec<egui::Event>, open: bool| -> Vec<MenuAction> {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                events,
                ..egui::RawInput::default()
            };
            let mut actions = Vec::new();
            let mut output_frame = ctx.run_ui(input, |ui| {
                ui.add_space(20.0);
                let button = ui.button(label::MENU_HINT);
                if open {
                    button.request_focus();
                }
                let shown = actions_menu(&button).open(true).show(|ui| {
                    let mut model = MenuModel {
                        output: &output,
                        removable: true,
                        can_grab: true,
                        grab: false,
                        touch: &mut touch,
                        command_line: &mut command,
                        switches: &switches,
                        choice: Some(RendererChoice::Auto),
                        renderer: Some(Renderer::Gles),
                        restarting: false,
                        show_log: &mut log,
                        show_stats: false,
                        status: Vec::new(),
                        measured_status: 0,
                    };
                    actions_menu_ui(ui, &mut model)
                });
                actions = shown.map(|shown| shown.inner).unwrap_or_default();
            });
            output_frame.textures_delta.clear();
            actions
        };
        frame(Vec::new(), true);
        frame(Vec::new(), true);
        // Down from the menu button enters the menu at its first row (the headers are not rows), Down again moves to
        // the second, and Enter picks it.
        frame(vec![key(egui::Key::ArrowDown)], false);
        frame(Vec::new(), false);
        frame(vec![key(egui::Key::ArrowDown)], false);
        frame(Vec::new(), false);
        let picked = frame(vec![key(egui::Key::Enter)], false);
        assert_eq!(picked, vec![MenuAction::RemoveOutput]);
    }

    #[test]
    fn the_status_line_names_the_renderer_and_how_it_was_chosen() {
        assert_eq!(
            renderer_label(Some(Renderer::Vulkan), RendererChoice::Auto),
            "Vulkan (automatic)"
        );
        assert_eq!(
            renderer_label(Some(Renderer::Gles), RendererChoice::Fixed(Renderer::Gles)),
            "OpenGL ES"
        );
        assert_eq!(
            renderer_label(Some(Renderer::Software), RendererChoice::Config),
            "Software"
        );
        assert_eq!(renderer_label(None, RendererChoice::Config), label::RENDERER_UNKNOWN);
    }

    #[test]
    fn cast_stats_count_frames_per_period_and_log_now_and_then() {
        let start = Instant::now();
        let mut stats = CastStats::new(start);
        for frame in 1..=59 {
            let at = start + Duration::from_millis(frame * 33);
            assert_eq!(stats.frame(Duration::from_millis(2), at), None);
        }
        assert!(stats.rate.is_none(), "no period ended yet");
        // The 60th frame ends the first 2 s period; the log waits for 10 s.
        assert_eq!(stats.frame(Duration::from_millis(2), start + STATS_PERIOD), None);
        let (fps, ms) = stats.rate.unwrap();
        assert!((fps - 30.0).abs() < 0.01, "{fps}");
        assert!((ms - 2.0).abs() < 0.01, "{ms}");
        let logged = stats.frame(Duration::from_millis(4), start + STATS_LOG_PERIOD);
        assert!(logged.is_some_and(|(_, ms)| (ms - 4.0).abs() < 0.01), "{logged:?}");
    }
}
