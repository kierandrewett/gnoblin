//! The devkit's windows: one per output of the session, and the session's log on request.
//!
//! The first output (the lowest number) is shown in eframe's root window; every other output gets a viewport of its own,
//! a real host window. The devkit draws each window's frame itself, after the old nested session's window: a thin dark
//! 32-point title bar with the title (`Gnoblin session (NESTED-1)`, then `Input grabbed` or `Input grab refused` while
//! *Grab input* is on, unless the session is gone or the picture failed) centred in small light-grey text, plain glyph
//! buttons at the right (the menu `≡`, which opens the session's actions, then minimise, maximise and close), and a
//! 4-point border of the bar's colour round the picture; dragging the bar moves the window, a double click maximises it,
//! and the edges resize it. Below the bar is the output's picture and nothing else. Each output's window:
//!
//! - draws its output's newest frame from the devkit link ([`gnoblin_devkit::display`]) as a texture at the output's
//!   pixel size (one output pixel per host logical pixel, whatever the output's scale), from the top-left corner of the
//!   area inside the frame, and answers the frame once it is uploaded, so the session draws its next one; frames are taken and
//!   answered also while the desktop holds the window's paints back (`App::logic`), so a hidden window or a late frame
//!   callback never stops the session;
//! - sends what the pointer does over that area to the session over the link, as motion, buttons and scroll in the
//!   output's logical coordinates (the position in the picture divided by the scale), or as one touch point while
//!   *Emulate touch* is on; the session draws its own cursor into its frames, so the desktop's is hidden over the picture; a click there gives the picture the focus, and while
//!   it has it (and the window has the host's), the host keyboard's evdev keys go to the session ([`crate::host`]);
//! - follows its size: when the area inside the frame stays a different size from the output's pixel size for
//!   [`SETTLE`], the output is driven at that size in pixels, keeping its scale (the scale sets how big things are drawn
//!   in those pixels: the logical size is the pixels divided by the scale); when the output's size changes
//!   for another reason (the *Size* menu, `gnoblinctl`), the window is resized to fit it.
//!
//! The menu ([`actions_menu_ui`]) is short and grouped by what people do: a search field, then *Screenshot*, *Reload
//! session* and *Run command…* (a small run dialog); the *Outputs*, *Input*, *Plugins* and *Renderer* submenus, each
//! with its state beside it (*Input* holds *Send keys*, the chords of [`gnoblin_devkit::chords`]); *Show log*, *Show
//! stats* (also Ctrl+Shift+F12) and the *Stats* submenu, a switch and a slot for each panel of the overlay
//! ([`crate::stats_menu`]); and a line for each state that is not the normal one. Its button stays pressed while it is
//! open. The *Renderer* submenu starts a session the devkit started again with another renderer (a thread of its own
//! stops it and starts the next at the outputs' sizes, and the session thread serves the new one). The frame rate and
//! what a frame costs the window go to the log every [`STATS_LOG_PERIOD`], and to the stats overlay over each output's
//! picture ([`crate::panel`]).
//!
//! The menu and each submenu scroll when they are taller than the window ([`crate::search::List::scroll`]). The search
//! field has the keyboard when the menu opens; what is typed in it narrows the menu to the rows of every submenu whose
//! label has all the words, one section after the other ([`crate::search`]).
//!
//! The menus are drawn with the devkit's own rows on egui's style as [`crate::style`] sets it: square, flat, the title
//! bar's colours, each menu as wide as its longest row's measured text (and no wider than the window), every row one
//! line high.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::containers::menu::SubMenu;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Vec2, ViewportId};
use gnoblin_devkit::chords::{self, Chord};
use gnoblin_devkit::display::{DisplayHandle, Pixels, Shown};
use gnoblin_devkit::figures;
use gnoblin_devkit::launch::{self, LOG_LINES, NestedSession};
use gnoblin_devkit::layout::Panel;
use gnoblin_devkit::link::{self, DevkitLink, DevkitOutput, SessionFigures};
use gnoblin_devkit::renderer::{Renderer, RendererChoice};
use gnoblin_devkit::stats::{CompositorFrames, DevkitMemory, DevkitState, FrameHistory, Grab};
use gnoblin_devkit::status::SessionStatus;
use gnoblin_devkit::switches::{PluginSwitches, RowState};
use gnoblin_proto::devkit_link::TouchPhase;

use crate::SessionPlan;
use crate::egl::Egl;
use crate::host::{HostFlags, HostInput, HostSeat, STATS_SHORTCUT};
use crate::panel::{self, FramePath, HudView, StatsPanel};
use crate::presentation::HostPresentation;
use crate::search::{Hit, Jump, List, MenuSearch};
use crate::stats_menu::{self, StatsChange};
use crate::style::{self, Mark, Row, colour};
use crate::texture::OutputTexture;
use crate::worker::{SessionCommand, SessionWorker, Update};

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

/// The smallest output the window drives, in pixels.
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

/// The scales the *Outputs* menu offers, in percent.
const SCALE_PRESETS: &[u32] = &[100, 125, 150, 175, 200];

/// The supersample factors the *Outputs* menu offers, in percent (100 is off).
const SUPERSAMPLE_PRESETS: &[u32] = &[100, 125, 150, 200];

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
    pub const OUTPUTS: &str = "Outputs";
    pub const SIZE: &str = "Size";
    pub const SCALE: &str = "Scale";
    pub const SUPERSAMPLE: &str = "Supersample";
    pub const SUPERSAMPLE_OFF: &str = "Off";
    pub const INPUT: &str = "Input";
    pub const GRAB_ON: &str = "grab";
    pub const TOUCH_ON: &str = "touch";
    pub const GRAB_INPUT: &str = "Grab input";
    pub const GRAB_INPUT_HINT: &str =
        "Keep the desktop's shortcuts (Super, Alt+Tab) for the session while this window has the keyboard";
    pub const GRAB_INPUT_DISABLED: &str = "The desktop does not offer zwp_keyboard_shortcuts_inhibit_manager_v1";
    pub const GRAB_REFUSED: &str = "refused";
    pub const SEND_KEYS: &str = "Send keys";
    pub const SEND_KEYS_HINT: &str = "Press and release these keys in the session, as if typed in this window";
    pub const EMULATE_TOUCH: &str = "Emulate touch";
    pub const EMULATE_TOUCH_HINT: &str = "The left button and the pointer's motion become one touch point";
    pub const COMMAND_HINT: &str = "Command to run in the session";
    pub const RUN: &str = "Run";
    pub const RUN_COMMAND: &str = "Run command…";
    pub const RUN_TITLE: &str = "Run command";
    pub const RUN_NOTE: &str = "Runs with sh -c in the session; what it writes goes to the log";
    pub const PLUGINS: &str = "Plugins";
    pub const RELOAD: &str = "Reload session";
    pub const RELOAD_HINT: &str = "Reload the session's configuration";
    pub const SCREENSHOT: &str = "Screenshot";
    pub const SHOW_LOG: &str = "Show log";
    pub const LOG_TITLE: &str = "Gnoblin session log";
    pub const INPUT_NOT_CONNECTED: &str = "input not connected";
    pub const DISPLAY_ENDED: &str = "the session's display link ended";
    pub const WAITING_FIRST_FRAME: &str = "Waiting for the output's first frame";
    pub const SHORTCUTS_NOT_GRABBED: &str = "shortcuts not grabbed";
    pub const NO_PLUGINS: &str = "No plugins reported";
    pub const REFRESH: &str = "Refresh";
    pub const SESSION_TITLE: &str = "Gnoblin session";
    pub const SUBTITLE_SEPARATOR: &str = " - ";
    pub const SWITCHING_ON: &str = "switching on…";
    pub const SWITCHING_OFF: &str = "switching off…";
    pub const SWITCH_FAILED: &str = "switch failed";
    pub const UNLISTED: &str = "not listed";
    pub const RENDERER: &str = "Renderer";
    pub const RENDERER_HINT: &str = "Starts the session again drawing with this renderer: the programs running in it end, and the command the devkit was started with runs again";
    pub const RESTARTING: &str = "Restarting the session with ";
    pub const AUTOMATIC: &str = "automatic";
    pub const RENDERER_UNKNOWN: &str = "renderer unknown";
    pub const SHOW_STATS: &str = "Show stats";
    pub const STATS_SHORTCUT: &str = "Ctrl+Shift+F12";
    pub const PLUGINS_ON: &str = " on";
    pub const SEARCH_HINT: &str = "Search";
    pub const NO_MATCH: &str = "No match";
    pub const ACTIONS: &str = "Actions";
    pub const OUTPUTS_SIZE: &str = "Outputs: Size";
    pub const OUTPUTS_SCALE: &str = "Outputs: Scale";
    pub const OUTPUTS_SUPERSAMPLE: &str = "Outputs: Supersample";

    /// Every text above.
    #[cfg(test)]
    pub const ALL: &[&str] = &[
        MENU_HINT,
        SHOW_STATS,
        STATS_SHORTCUT,
        OUTPUTS,
        SCALE,
        SUPERSAMPLE,
        SUPERSAMPLE_OFF,
        INPUT,
        GRAB_ON,
        TOUCH_ON,
        RUN_COMMAND,
        RUN_TITLE,
        RUN_NOTE,
        PLUGINS_ON,
        MINIMISE,
        MAXIMISE,
        RESTORE,
        CLOSE,
        ADD_OUTPUT,
        ADD_OUTPUT_HINT,
        REMOVE_OUTPUT,
        SIZE,
        GRAB_INPUT,
        GRAB_INPUT_HINT,
        GRAB_INPUT_DISABLED,
        GRAB_REFUSED,
        SEND_KEYS,
        SEND_KEYS_HINT,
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
        INPUT_NOT_CONNECTED,
        DISPLAY_ENDED,
        WAITING_FIRST_FRAME,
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
        RESTARTING,
        AUTOMATIC,
        RENDERER_UNKNOWN,
        SEARCH_HINT,
        NO_MATCH,
        ACTIONS,
        OUTPUTS_SIZE,
        OUTPUTS_SCALE,
        OUTPUTS_SUPERSAMPLE,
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

/// A scale in the *Outputs* menu, under its *Scale* header.
fn scale_label(scale: u32) -> String {
    format!("{scale} %")
}

/// The evdev codes of the pointer buttons egui reports.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

/// A wheel detent, in the 120ths the devkit link's scroll counts.
const DETENT: f32 = 120.0;

/// The points of a smooth scroll that make one detent: the surface units a `wl_pointer.axis` notch counts as, which is
/// how the nested backend converts the same scroll.
const POINTS_PER_DETENT: f32 = 10.0;

/// Opens the first window and runs until it is closed. The session is ended as the windows go. `plan` is how the
/// session was started, for the *Renderer* menu to start it again; `renderer` is what it draws with.
pub fn run(
    session: NestedSession,
    link: DevkitLink,
    first: &DevkitOutput,
    plan: SessionPlan,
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

/// The title the desktop shows for an output's window (in its window list, say): the title, then what *Grab input*
/// came to while it is on ([`Grab::label`]), as the title bar shows them.
fn native_title(output: &DevkitOutput, grab: Grab) -> String {
    match grab.label() {
        Some(grab) => format!("{}{}{grab}", title(output), label::SUBTITLE_SEPARATOR),
        None => title(output),
    }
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

/// The size a new window opens at: the output's pixel size and room for the frame.
fn initial_size(output: &DevkitOutput) -> Vec2 {
    let (width, height) = pixel_size(output);
    Vec2::new(
        logical(width).max(MIN_LOGICAL * 4.0) + border() * 2.0,
        logical(height).max(MIN_LOGICAL) + TITLE_BAR + border(),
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

/// What the run dialog asks this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunOutcome {
    Open,
    Run,
    Close,
}

/// The run dialog (*Run command…*): a small fixed box centred under the title bar with its title and a
/// close glyph, the command field and *Run*, a note of what running does, and why the last command could not be run.
/// Enter in the field runs the command; Escape closes the dialog. `focus` gives the field the keyboard (the dialog just
/// opened).
fn run_dialog(ctx: &egui::Context, command: &mut String, error: Option<&str>, focus: bool) -> RunOutcome {
    let mut outcome = RunOutcome::Open;
    egui::Window::new(label::RUN_TITLE)
        .id(egui::Id::unique("gnoblin-devkit-run"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .movable(false)
        .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, TITLE_BAR + 24.0))
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(10)))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            let note = style::text_width(ui.painter(), label::RUN_NOTE, style::HEADER_SIZE);
            ui.set_width(note.max(360.0).ceil());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label::RUN_TITLE).size(style::TEXT_SIZE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (rect, close) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                    if let Some(fill) = bar_fill(close.is_pointer_button_down_on(), false, close.hovered()) {
                        ui.painter().rect_filled(rect, 0.0, fill);
                    }
                    style::paint_close(ui.painter(), rect.center(), colour::TEXT);
                    if close.on_hover_text(label::CLOSE).clicked() {
                        outcome = RunOutcome::Close;
                    }
                });
            });
            ui.horizontal(|ui| {
                let button = style::flat_button_width(ui.painter(), label::RUN);
                let room = ui.available_width() - ui.spacing().item_spacing.x - button;
                let field = ui.add(
                    egui::TextEdit::singleline(command)
                        .hint_text(label::COMMAND_HINT)
                        .margin(Vec2::new(6.0, 4.0))
                        .desired_width(room),
                );
                if focus {
                    field.request_focus();
                }
                let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if style::flat_button(ui, label::RUN).clicked() || entered {
                    outcome = RunOutcome::Run;
                }
            });
            ui.label(
                egui::RichText::new(label::RUN_NOTE)
                    .size(style::HEADER_SIZE)
                    .color(colour::TEXT_BACKDROP),
            );
            if let Some(error) = error {
                ui.add(egui::Label::new(egui::RichText::new(error).color(colour::ERROR)).truncate());
            }
        });
    if outcome == RunOutcome::Open && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        outcome = RunOutcome::Close;
    }
    outcome
}

/// What a menu asks the window to do.
#[derive(Clone, Debug, PartialEq)]
enum MenuAction {
    AddOutput,
    RemoveOutput,
    /// Compose the output at this percent of its mode on each side (100 is off).
    Supersample(u32),
    Resize {
        width: u32,
        height: u32,
        scale_percent: u32,
    },
    Grab(bool),
    /// Press and release these evdev keys in the session ([`DisplayHandle::chord`]).
    SendKeys(Vec<u32>),
    OpenRun,
    TogglePlugin(String),
    RefreshPlugins,
    Renderer(RendererChoice),
    Reload,
    Screenshot,
    ShowStats(bool),
    /// A switch or a slot of the *Stats* submenu.
    Stats(StatsChange),
}

/// What the actions menu shows. *Emulate touch* and *Show log* change in place; the rest are [`MenuAction`]s.
struct MenuModel<'a> {
    output: &'a DevkitOutput,
    removable: bool,
    can_grab: bool,
    grab: bool,
    /// The desktop granted the grab: its inhibitor is active.
    granted: bool,
    touch: &'a mut bool,
    /// The *Send keys* menu's chords.
    chords: &'a [Chord],
    switches: &'a PluginSwitches,
    /// The renderer the session was started with.
    choice: RendererChoice,
    /// What the session draws with, when the devkit knows.
    renderer: Option<Renderer>,
    restarting: bool,
    show_log: &'a mut bool,
    /// The stats overlay: shown, its corner and its detail.
    stats: DevkitState,
    /// What is typed in the menu's search field.
    search: &'a mut MenuSearch,
    /// A line for each state that is not the normal one (the session gone, input not connected, the
    /// shortcuts not granted, a restart under way, an action that failed), in its colour; none when all is well. Each
    /// is cut to the menu's width and shown whole under the pointer: the menu does not grow for them.
    alerts: Vec<(String, Color32)>,
}

/// The actions menu: a search field, and under it the rows, in a scroll area no taller than the window.
///
/// The rows are short and grouped by what people do: the one-shot actions (*Screenshot*, *Reload session*, *Run
/// command…*), then a submenu each for the outputs, the input, the plugins and the renderer (each with its state
/// beside it), then the two windows it shows or hides (*Show log*, *Show stats*). Last, and not in the scroll area,
/// only when something is not as it should be, a line for each such state. It holds no row that cannot be used. It is as
/// wide as its widest row, and each submenu as wide as its own.
///
/// With something typed in the field, the menu shows instead the rows of every submenu one after the other, only those
/// whose label has every word typed, each section under its header; a section with no match is left out. Enter picks
/// the first of them. Answers what was asked.
fn actions_menu_ui(ui: &mut egui::Ui, model: &mut MenuModel<'_>) -> Vec<MenuAction> {
    let keys = model.search.keys(ui.ctx());
    let flat = model.search.is_searching();
    let mut actions = Vec::new();

    let mut probe = List::measure(model.search.query());
    menu_rows(ui, &mut probe, model, &mut actions);
    style::set_menu_width(ui, [probe.widest()]);
    let mut height = probe.height();
    if flat && probe.drawn() == 0 {
        height += style::LINE_HEIGHT;
    }

    model.search.field(ui, label::SEARCH_HINT);
    style::separator(ui);
    let footer = if model.alerts.is_empty() {
        0.0
    } else {
        style::SEPARATOR_HEIGHT + model.alerts.len() as f32 * style::LINE_HEIGHT
    };
    let top = model.search.take_fresh();
    let mut list = if flat {
        List::matching(model.search.query(), keys.enter)
    } else {
        List::all()
    };
    list.scroll(ui, height, footer, top, keys.jump, |ui, list| {
        menu_rows(ui, list, model, &mut actions);
        if flat && list.drawn() == 0 {
            style::status_line(ui, label::NO_MATCH, colour::TEXT_BACKDROP);
        }
    });

    if !model.alerts.is_empty() {
        style::separator(ui);
        for (text, colour) in &model.alerts {
            style::status_line(ui, text, *colour);
        }
    }
    actions
}

/// Whether a row that was shown was picked.
fn picked(hit: Option<Hit>) -> bool {
    hit.is_some_and(|hit| hit.picked)
}

/// A row that was shown, with `hint` under the pointer.
fn hinted(hit: Option<Hit>, hint: &str) -> Option<Hit> {
    hit.map(|hit| hit.hover(hint))
}

/// The rows of the actions menu, through `list`: submenus as they are, or every submenu's rows after each other for a
/// search (what the list is for says which).
fn menu_rows(ui: &mut egui::Ui, list: &mut List, model: &mut MenuModel<'_>, actions: &mut Vec<MenuAction>) {
    let output = model.output;
    let renderer_enabled = !model.restarting;
    list.section(ui, None, label::ACTIONS);
    session_rows(ui, list, actions);
    if list.is_flat() {
        window_rows(ui, list, model, actions);
        if let Some(action) = outputs_menu(ui, list, output, model.removable) {
            actions.push(action);
            ui.close();
        }
        let grab = GrabState {
            offered: model.can_grab,
            on: model.grab,
            granted: model.granted,
        };
        if let Some(action) = input_menu(ui, list, grab, &mut *model.touch, model.chords) {
            if matches!(action, MenuAction::SendKeys(_)) {
                ui.close();
            }
            actions.push(action);
        }
        let rows = plugin_menu(ui, list, model.switches);
        if let Some((name, _)) = rows.iter().find(|(_, switch)| switch.changed()) {
            actions.push(MenuAction::TogglePlugin(name.clone()));
        }
        if picked(list.row(ui, Row::new(label::REFRESH))) {
            actions.push(MenuAction::RefreshPlugins);
        }
        if renderer_enabled && let Some(choice) = renderer_menu(ui, list, model.choice, model.renderer) {
            actions.push(MenuAction::Renderer(choice));
            ui.close();
        }
        return;
    }

    let weak = colour::TEXT_BACKDROP;
    let input_state = input_state(model.grab, *model.touch);
    let on = model.switches.rows().filter(|row| row.on()).count();
    let plugins_state = format!("{on}/{}{}", model.switches.rows().len(), label::PLUGINS_ON);
    let renderer_state = renderer_label(model.renderer, model.choice);
    let outputs = Row::new(label::OUTPUTS).submenu();
    let input = match &input_state {
        Some(state) => Row::new(label::INPUT).state(state, weak),
        None => Row::new(label::INPUT),
    }
    .submenu();
    let plugins = Row::new(label::PLUGINS).state(&plugins_state, weak).submenu();
    let renderer = Row::new(label::RENDERER)
        .state(&renderer_state, weak)
        .submenu()
        .enabled(renderer_enabled);

    list.rule(ui);
    if let Some(hit) = list.row(ui, outputs) {
        SubMenu::new().show(ui, &hit.response, |ui| {
            let (action, _) = list_menu(ui, &[], |ui, list| outputs_menu(ui, list, output, model.removable));
            if let Some(action) = action {
                actions.push(action);
                ui.close();
            }
        });
    }
    if let Some(hit) = list.row(ui, input) {
        SubMenu::new().show(ui, &hit.response, |ui| {
            let grab = GrabState {
                offered: model.can_grab,
                on: model.grab,
                granted: model.granted,
            };
            let (action, _) = list_menu(ui, &[], |ui, list| {
                input_menu(ui, list, grab, &mut *model.touch, model.chords)
            });
            if let Some(action) = action {
                if matches!(action, MenuAction::SendKeys(_)) {
                    // The menu closes, so what the keys did in the session is in sight.
                    ui.close();
                }
                actions.push(action);
            }
        });
    }
    if let Some(hit) = list.row(ui, plugins) {
        SubMenu::new().show(ui, &hit.response, |ui| {
            let (rows, pinned) = list_menu(ui, &[Row::new(label::REFRESH)], |ui, list| {
                plugin_menu(ui, list, model.switches)
            });
            if let Some((name, _)) = rows.iter().find(|(_, switch)| switch.changed()) {
                actions.push(MenuAction::TogglePlugin(name.clone()));
            }
            if pinned.iter().any(egui::Response::clicked) {
                actions.push(MenuAction::RefreshPlugins);
            }
        });
    }
    if let Some(hit) = list.row(ui, renderer)
        && renderer_enabled
    {
        SubMenu::new().show(ui, &hit.response, |ui| {
            let (choice, _) = list_menu(ui, &[], |ui, list| {
                renderer_menu(ui, list, model.choice, model.renderer)
            });
            if let Some(choice) = choice {
                actions.push(MenuAction::Renderer(choice));
                ui.close();
            }
        });
    }

    list.rule(ui);
    window_rows(ui, list, model, actions);
}

/// The one-shot actions: *Screenshot*, *Reload session* and *Run command…*.
fn session_rows(ui: &mut egui::Ui, list: &mut List, actions: &mut Vec<MenuAction>) {
    if picked(list.row(ui, Row::new(label::SCREENSHOT))) {
        actions.push(MenuAction::Screenshot);
        ui.close();
    }
    if picked(hinted(list.row(ui, Row::new(label::RELOAD)), label::RELOAD_HINT)) {
        actions.push(MenuAction::Reload);
        ui.close();
    }
    if picked(list.row(ui, Row::new(label::RUN_COMMAND))) {
        actions.push(MenuAction::OpenRun);
        ui.close();
    }
}

/// The two windows the devkit shows or hides: the log and the stats overlay.
fn window_rows(ui: &mut egui::Ui, list: &mut List, model: &mut MenuModel<'_>, actions: &mut Vec<MenuAction>) {
    let log = Row::new(label::SHOW_LOG).mark(Mark::Check(*model.show_log));
    if picked(list.row(ui, log)) {
        *model.show_log = !*model.show_log;
    }
    let stats = Row::new(label::SHOW_STATS)
        .mark(Mark::Check(model.stats.open))
        .state(label::STATS_SHORTCUT, colour::TEXT_BACKDROP);
    if picked(list.row(ui, stats)) {
        actions.push(MenuAction::ShowStats(!model.stats.open));
    }
    stats_rows(ui, list, model, actions);
}

/// The *Stats* rows: a submenu of the overlay's panels, or in a search the panels' rows with the other rows'.
fn stats_rows(ui: &mut egui::Ui, list: &mut List, model: &mut MenuModel<'_>, actions: &mut Vec<MenuAction>) {
    let layout = &model.stats.layout;
    if list.is_flat() {
        if let Some(change) = stats_menu::stats_menu(ui, list, layout) {
            actions.push(MenuAction::Stats(change));
        }
        return;
    }
    let state = stats_menu::state(layout);
    let row = Row::new(stats_menu::label::STATS)
        .state(&state, colour::TEXT_BACKDROP)
        .submenu();
    if let Some(hit) = list.row(ui, row) {
        SubMenu::new().show(ui, &hit.response, |ui| {
            let (change, _) = list_menu(ui, &[], |ui, list| stats_menu::stats_menu(ui, list, layout));
            if let Some(change) = change {
                actions.push(MenuAction::Stats(change));
            }
        });
    }
}

/// A submenu's rows: as wide as its widest row (and the `pinned` rows drawn under the list), and in a scroll area no
/// taller than the window, with the `pinned` rows under it, always in view. `emit` draws the rows through its list; it
/// runs twice, once to measure them. Answers what `emit` did in the second run, and the pinned rows' responses.
pub(crate) fn list_menu<R>(
    ui: &mut egui::Ui,
    pinned: &[Row<'_>],
    mut emit: impl FnMut(&mut egui::Ui, &mut List) -> R,
) -> (R, Vec<egui::Response>) {
    let mut probe = List::measure("");
    emit(ui, &mut probe);
    for row in pinned {
        probe.reserve(ui, *row);
    }
    style::set_menu_width(ui, [probe.widest()]);
    let reserve = if pinned.is_empty() {
        0.0
    } else {
        style::SEPARATOR_HEIGHT + pinned.len() as f32 * style::ROW_HEIGHT
    };
    let result = List::all().scroll(ui, probe.height(), reserve, false, Jump::default(), |ui, list| {
        emit(ui, list)
    });
    let mut responses = Vec::with_capacity(pinned.len());
    if !pinned.is_empty() {
        style::separator(ui);
        for row in pinned {
            responses.push(style::row(ui, *row));
        }
    }
    (result, responses)
}

/// What the *Input* row says beside it: the switches that are on (none when both are off).
fn input_state(grab: bool, touch: bool) -> Option<String> {
    match (grab, touch) {
        (true, true) => Some(format!("{}, {}", label::GRAB_ON, label::TOUCH_ON)),
        (true, false) => Some(label::GRAB_ON.to_owned()),
        (false, true) => Some(label::TOUCH_ON.to_owned()),
        (false, false) => None,
    }
}

/// What picking `scale_percent` in the *Outputs* menu asks for: the output's pixel size, unchanged, at the new scale.
fn scale_action(pixels: (u32, u32), scale_percent: u32) -> MenuAction {
    MenuAction::Resize {
        width: pixels.0,
        height: pixels.1,
        scale_percent,
    }
}

/// A supersample factor in the *Outputs* menu: `Off`, or the factor as `1.25x`.
fn supersample_label(percent: u32) -> String {
    if percent == 100 {
        return label::SUPERSAMPLE_OFF.to_owned();
    }
    let factor = format!("{:.2}", f64::from(percent) / 100.0);
    format!("{}x", factor.trim_end_matches('0').trim_end_matches('.'))
}

/// The *Outputs* rows: the output's two lines (the same as everywhere an output is shown), then the size presets,
/// the scales and the supersample factors under their headers, then adding this output's twin and removing this output
/// (which is not offered for the session's last output). Answers what a click asked for.
fn outputs_menu(ui: &mut egui::Ui, list: &mut List, output: &DevkitOutput, removable: bool) -> Option<MenuAction> {
    let pixels = pixel_size(output);
    let scale_percent = output.scale_percent();
    let supersample_percent = link::percent(output.supersample);
    let sizes: Vec<String> = SIZE_PRESETS
        .iter()
        .map(|&(width, height)| size_label(width, height))
        .collect();
    let scales: Vec<String> = SCALE_PRESETS.iter().map(|&scale| scale_label(scale)).collect();
    let supersamples: Vec<String> = SUPERSAMPLE_PRESETS
        .iter()
        .map(|&factor| supersample_label(factor))
        .collect();
    for line in &output.lines() {
        list.mono(ui, line, colour::TEXT);
    }
    list.rule(ui);
    let mut action = None;
    list.section(ui, Some(label::SIZE), label::OUTPUTS_SIZE);
    for (&(width, height), text) in SIZE_PRESETS.iter().zip(&sizes) {
        if picked(list.row(ui, Row::new(text).mark(Mark::Radio(pixels == (width, height))))) {
            action = Some(MenuAction::Resize {
                width,
                height,
                scale_percent,
            });
        }
    }
    list.section(ui, Some(label::SCALE), label::OUTPUTS_SCALE);
    for (&scale, text) in SCALE_PRESETS.iter().zip(&scales) {
        if picked(list.row(ui, Row::new(text).mark(Mark::Radio(scale_percent == scale)))) {
            // The same pixel size at the new scale, so the window keeps its size and everything in it draws bigger (or
            // smaller): the logical size becomes the pixels divided by the scale. Supersample is the control for a
            // sharper picture at the same size.
            action = Some(scale_action(pixels, scale));
        }
    }
    list.section(ui, Some(label::SUPERSAMPLE), label::OUTPUTS_SUPERSAMPLE);
    for (&factor, text) in SUPERSAMPLE_PRESETS.iter().zip(&supersamples) {
        if picked(list.row(ui, Row::new(text).mark(Mark::Radio(supersample_percent == factor)))) {
            action = Some(MenuAction::Supersample(factor));
        }
    }
    list.rule(ui);
    list.section(ui, None, label::OUTPUTS);
    if picked(hinted(
        list.row(ui, Row::new(label::ADD_OUTPUT)),
        label::ADD_OUTPUT_HINT,
    )) {
        action = Some(MenuAction::AddOutput);
    }
    if removable && picked(list.row(ui, Row::new(label::REMOVE_OUTPUT))) {
        action = Some(MenuAction::RemoveOutput);
    }
    action
}

/// What the *Grab input* row shows: whether the desktop offers the grab, whether it is switched on, and whether the
/// desktop granted it (its inhibitor is active).
#[derive(Clone, Copy, Debug)]
struct GrabState {
    offered: bool,
    on: bool,
    granted: bool,
}

/// The *Input* rows: *Grab input* (when the desktop offers it; switched on and not granted, it says so beside it),
/// *Emulate touch*, which flips in place, and the *Send keys* submenu. Answers a grab that was switched, or a chord to
/// send.
fn input_menu(
    ui: &mut egui::Ui,
    list: &mut List,
    grab: GrabState,
    touch: &mut bool,
    chords: &[Chord],
) -> Option<MenuAction> {
    list.section(ui, None, label::INPUT);
    let grab_row = Row::new(label::GRAB_INPUT)
        .mark(Mark::Check(grab.on))
        .enabled(grab.offered);
    let grab_row = if Grab::of(grab.on, grab.granted) == Grab::Asked {
        grab_row.state(label::GRAB_REFUSED, colour::WARN)
    } else {
        grab_row
    };
    let touch_row = Row::new(label::EMULATE_TOUCH).mark(Mark::Check(*touch));
    let mut action = None;
    let grab_hint = if grab.offered {
        label::GRAB_INPUT_HINT
    } else {
        label::GRAB_INPUT_DISABLED
    };
    if picked(hinted(list.row(ui, grab_row), grab_hint)) {
        action = Some(MenuAction::Grab(!grab.on));
    }
    if picked(hinted(list.row(ui, touch_row), label::EMULATE_TOUCH_HINT)) {
        *touch = !*touch;
    }
    if list.is_flat() {
        if let Some(chord) = send_keys_menu(ui, list, chords) {
            action = Some(MenuAction::SendKeys(chord.keys.clone()));
        }
    } else {
        list.rule(ui);
        if let Some(hit) = list.row(ui, Row::new(label::SEND_KEYS).submenu()) {
            SubMenu::new().show(ui, &hit.response, |ui| {
                let (chord, _) = list_menu(ui, &[], |ui, list| send_keys_menu(ui, list, chords));
                if let Some(chord) = chord {
                    action = Some(MenuAction::SendKeys(chord.keys.clone()));
                }
            });
        }
    }
    action
}

/// The *Send keys* rows: each chord ([`chords::menu`]), with what it does beside it. Answers the chord that was
/// picked.
fn send_keys_menu<'a>(ui: &mut egui::Ui, list: &mut List, chords: &'a [Chord]) -> Option<&'a Chord> {
    list.section(ui, None, label::SEND_KEYS);
    let mut picked_chord = None;
    for chord in chords {
        let row = match &chord.action {
            Some(action) => Row::new(&chord.name).state(action, colour::TEXT_BACKDROP),
            None => Row::new(&chord.name),
        };
        if picked(hinted(list.row(ui, row), label::SEND_KEYS_HINT)) {
            picked_chord = Some(chord);
        }
    }
    picked_chord
}

/// The *Renderer* rows: each choice, the one `current` marked, and what *As config.kdl says* resolved to beside it.
/// Answers another choice that was picked.
fn renderer_menu(
    ui: &mut egui::Ui,
    list: &mut List,
    current: RendererChoice,
    drawing: Option<Renderer>,
) -> Option<RendererChoice> {
    list.section(ui, None, label::RENDERER);
    let resolved = renderer_label(drawing, RendererChoice::Config);
    let mut chosen = None;
    for choice in RendererChoice::ALL {
        let row = Row::new(choice.label()).mark(Mark::Radio(current == choice));
        let row = if choice == RendererChoice::Config && current == RendererChoice::Config {
            row.state(&resolved, colour::TEXT_BACKDROP)
        } else {
            row
        };
        if picked(hinted(list.row(ui, row), label::RENDERER_HINT)) && current != choice {
            chosen = Some(choice);
        }
    }
    chosen
}

/// The plugin rows: each plugin's switch with its name, and its state right-aligned beside it, the plugins in
/// alphabetical order ([`PluginSwitches::rows`]). Every row keeps its place, its id (salted with the plugin's name, not
/// its position) and its size through a switch and a new list: the menu is as wide as its longest name with the
/// longest state a row can show beside it. The plugin's error shows under the pointer. Answers each row's plugin and
/// switch (the rows the search leaves out are not answered); the one whose switch was picked has `changed()`.
fn plugin_menu(ui: &mut egui::Ui, list: &mut List, switches: &PluginSwitches) -> Vec<(String, egui::Response)> {
    if switches.is_empty() {
        list.status(ui, label::NO_PLUGINS, colour::TEXT_BACKDROP);
        return Vec::new();
    }
    list.section(ui, None, label::PLUGINS);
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
        let width = |text: &str| style::text_width(ui.painter(), text, style::TEXT_SIZE);
        width(a).total_cmp(&width(b))
    })
    .unwrap_or_default();
    for row in switches.rows() {
        list.reserve(
            ui,
            Row::new(row.name()).mark(Mark::Check(true)).state(widest, colour::TEXT),
        );
    }
    let mut rows = Vec::with_capacity(switches.rows().len());
    for (row, (state, state_colour)) in switches.rows().zip(&states) {
        let hit = ui
            .push_id(("plugin-switch", row.name()), |ui| {
                list.row(
                    ui,
                    Row::new(row.name())
                        .mark(Mark::Check(row.on()))
                        .state(state, *state_colour),
                )
            })
            .inner;
        let Some(hit) = hit else {
            continue;
        };
        let mut switch = hit.response;
        if hit.picked {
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

/// The output's size in pixels: its mode's, or its logical size when the mode cannot be read.
fn pixel_size(output: &DevkitOutput) -> (u32, u32) {
    output.pixels().unwrap_or((output.width, output.height))
}

/// A pixel size as points. Output sides are at most 8192, which an `f32` holds exactly.
#[allow(clippy::cast_precision_loss)]
fn logical(side: u32) -> f32 {
    side as f32
}

/// What the window keeps of one output's frames.
struct OutputView {
    stats: FrameStats,
    /// The frames the window showed in the last few seconds, for the stats panel.
    history: FrameHistory,
    /// How the last frame reached the window.
    path: Option<FramePath>,
    /// The compositor's mean draw time over each period it published for the output, oldest first, in milliseconds: the
    /// stats overlay's draw chart.
    draw: VecDeque<f32>,
    /// How many frames the compositor had presented when the last reading was kept.
    presented: u64,
}

impl OutputView {
    fn new(now: Instant) -> Self {
        Self {
            stats: FrameStats::new(now),
            history: FrameHistory::new(now),
            path: None,
            draw: VecDeque::new(),
            presented: 0,
        }
    }

    /// Keeps the compositor's draw time when it published a new period (it presented more frames since the last reading).
    #[allow(clippy::cast_possible_truncation)]
    fn keep_draw(&mut self, frames: Option<CompositorFrames>) {
        let Some(frames) = frames else {
            return;
        };
        if frames.presented == self.presented {
            return;
        }
        self.presented = frames.presented;
        if self.draw.len() == panel::DRAW_HISTORY {
            self.draw.pop_front();
        }
        self.draw.push_back(frames.draw_ms as f32);
    }
}

/// How often an output's frame rate and the window's cost per frame are worked out again.
const STATS_PERIOD: Duration = Duration::from_secs(2);

/// How often they are written to the log.
const STATS_LOG_PERIOD: Duration = Duration::from_secs(10);

/// What an output's frames cost the window: how many arrived and how long putting them in its texture took.
struct FrameStats {
    since: Instant,
    frames: u32,
    busy: Duration,
    /// The last period's frames per second and milliseconds per frame.
    rate: Option<(f64, f64)>,
    logged: Instant,
}

impl FrameStats {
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
    /// The output's size in pixels when the window last looked.
    last_pixels: (u32, u32),
    /// A size the area under the title bar has had since an instant, which the output does not have yet.
    mismatch: Option<((u32, u32), Instant)>,
    /// The size in pixels the output was last asked for.
    requested: Option<(u32, u32)>,
    /// Until when a size different from the output's is the window still fitting it.
    fit_until: Option<Instant>,
    /// The buttons pressed over the picture and not released yet, as evdev codes.
    buttons: BTreeSet<u32>,
    /// Whether the emulated touch point is down.
    touching: bool,
    /// Whether the pointer was last sent into this output (so leaving the picture is sent as the pointer leaving).
    inside: bool,
    /// The part of a smooth scroll not sent yet, in 120ths of a detent.
    scroll: Vec2,
}

impl OutputWindow {
    fn new(output: &DevkitOutput) -> Self {
        Self {
            initial: initial_size(output),
            last_pixels: (0, 0),
            mismatch: None,
            requested: None,
            fit_until: None,
            buttons: BTreeSet::new(),
            touching: false,
            inside: false,
            scroll: Vec2::ZERO,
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
    /// How the session was started, to start it again with another renderer.
    plan: SessionPlan,
    /// What the session draws with, when the devkit knows.
    renderer: Option<Renderer>,
    restarting: Option<Restarting>,
    worker: Option<SessionWorker>,
    host: Option<HostInput>,
    flags: Arc<HostFlags>,
    /// Where the host keyboard's keys go: the session's display.
    seat: Arc<HostSeat>,
    /// The session's display: its outputs' frames, and where the window's pointer goes. `None` while a restart stops
    /// the session and starts the next.
    display: Option<DisplayHandle>,
    updates: Receiver<Update>,
    outputs: Vec<DevkitOutput>,
    /// What the window keeps of each output's frames, by output number.
    views: BTreeMap<u64, OutputView>,
    /// Each output's texture, by output number.
    textures: BTreeMap<u64, OutputTexture>,
    /// The textures of outputs that are gone, for the next new output: a native texture cannot be given back to
    /// egui's painter, so it is kept and reused rather than dropped.
    spare_textures: Vec<OutputTexture>,
    /// Why the last texture could not be made, so the log says it once.
    texture_error: Option<String>,
    /// The EGL calls that import a GPU frame, when the window's display has them: then the session sends its frames
    /// in GPU buffers.
    egl: Option<Egl>,
    windows: BTreeMap<u64, OutputWindow>,
    /// The plugin menu's rows.
    switches: PluginSwitches,
    /// The *Send keys* menu's chords, with the session's `shortcuts` as the session thread last read them.
    chords: Vec<Chord>,
    touch: bool,
    grab: bool,
    /// Why the last action failed (keys that cannot reach the session, a message of the session thread, a restart that
    /// fell back), until the next one succeeds: the menu shows it.
    alert: Option<String>,
    ended: Option<String>,
    /// The run dialog's command line.
    command_line: String,
    /// The output whose window shows the run dialog, while it is open.
    run_dialog: Option<u64>,
    /// Whether the run dialog's field takes the keyboard on its next frame (it just opened).
    run_focus: bool,
    /// The actions menu's search.
    menu_search: MenuSearch,
    /// Why the last command could not be run.
    run_error: Option<String>,
    /// Whether the log window is open.
    show_log: bool,
    log: VecDeque<String>,
    log_seen: u64,
    root_title: String,
    /// The stats panel's CPU readings.
    panel: StatsPanel,
    /// What the devkit keeps for its next run: the overlay shown, the grab on.
    memory: DevkitMemory,
    /// The session's configuration and plugins, as the session thread last read them for the overlay.
    status: SessionStatus,
    /// Whether the session thread was last told to read them (it reads them while the overlay is shown).
    status_watched: Option<bool>,
    /// The desktop's presentation feedback for the root window's paints, when the window is on Wayland.
    host_presentation: Option<HostPresentation>,
    /// The frames of the session uploaded since the root window last asked the desktop about a paint, as connector and
    /// sequence.
    unpainted: Vec<(String, u64)>,
    /// The frames each request the desktop has not answered covers, by the request's number.
    painted: BTreeMap<u64, Vec<(String, u64)>>,
    /// The refresh rate last told the session for each output, in millihertz.
    refresh_sent: BTreeMap<String, u32>,
    /// What the session says of the focused window, its counts, the plugin thread and the seat, as the session thread last
    /// read them for the overlay.
    figures: SessionFigures,
    /// The last warnings and errors of the session's log, for the overlay, worked out from `log` when it changes.
    log_tail: Vec<figures::LogEntry>,
    /// Whether `log_tail` was worked out on the last turn, that is the log panel was shown.
    log_tail_kept: bool,
}

impl Devkit {
    fn new(
        creation: &eframe::CreationContext<'_>,
        session: NestedSession,
        link: DevkitLink,
        plan: SessionPlan,
        renderer: Option<Renderer>,
    ) -> Result<Self, String> {
        let ctx = creation.egui_ctx.clone();
        // eframe made its GL context current for this call, so the display a GPU buffer would be imported on is known
        // now, before the session's compositor asks which formats the window imports.
        let egl = Egl::load()
            .inspect_err(|reason| crate::log::info!("the session's frames come in memory: {reason}"))
            .ok();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        // Ctrl with + and - belong to the session while the picture has the keyboard; the menu does not zoom.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let outputs = link.outputs();
        let (updates_in, updates) = std::sync::mpsc::channel();
        let worker = SessionWorker::spawn(link, ctx.clone(), updates_in)
            .map_err(|error| format!("the session thread could not start: {error}"))?;
        let flags = Arc::new(HostFlags::default());
        // *Grab input* as the last run left it: the key reader asks for it once a devkit window has the keyboard.
        let memory = DevkitMemory::load(DevkitState::path());
        flags.grab.store(memory.grab(), Ordering::Relaxed);
        let seat = Arc::new(HostSeat::default());
        let mut alert = None;
        let host = match HostInput::start(creation, Arc::clone(&flags), Arc::clone(&seat)) {
            Ok(host) => Some(host),
            Err(reason) => {
                alert = Some(format!("keys cannot be sent to the session: {reason}"));
                None
            }
        };
        let host_presentation = host.as_ref().map(HostInput::presentation);
        let display = session.display();
        connect_display(&display, egl.as_ref(), &seat, &ctx);
        let root_title = outputs.first().map(title).unwrap_or_default();
        Ok(Self {
            session: Some(session),
            plan,
            renderer,
            restarting: None,
            worker: Some(worker),
            host,
            flags,
            seat,
            display: Some(display),
            updates,
            outputs,
            views: BTreeMap::new(),
            textures: BTreeMap::new(),
            spare_textures: Vec::new(),
            texture_error: None,
            egl,
            windows: BTreeMap::new(),
            switches: PluginSwitches::default(),
            chords: chords::menu(&[]),
            touch: false,
            grab: memory.grab(),
            alert,
            ended: None,
            command_line: String::new(),
            run_dialog: None,
            run_focus: false,
            menu_search: MenuSearch::default(),
            run_error: None,
            show_log: false,
            log: VecDeque::new(),
            log_seen: 0,
            root_title,
            panel: StatsPanel::default(),
            memory,
            status: SessionStatus::default(),
            status_watched: None,
            host_presentation,
            unpainted: Vec::new(),
            painted: BTreeMap::new(),
            refresh_sent: BTreeMap::new(),
            figures: SessionFigures::default(),
            log_tail: Vec::new(),
            log_tail_kept: false,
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
    fn drain(&mut self, ctx: &egui::Context) {
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Outputs(outputs) => {
                    self.views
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
                        if let Some(mut texture) = self.textures.remove(&number) {
                            if let Some(egl) = &self.egl {
                                texture.release(egl);
                            }
                            self.spare_textures.push(texture);
                        }
                    }
                    for output in &outputs {
                        self.views
                            .entry(output.number)
                            .or_insert_with(|| OutputView::new(Instant::now()))
                            .keep_draw(output.frames);
                    }
                    self.outputs = outputs;
                }
                Update::Plugins(rows) => self.switches.report(rows),
                Update::Shortcuts(shortcuts) => self.chords = chords::menu(&shortcuts),
                Update::PluginWritten { name, enabled, result } => self.switches.written(&name, enabled, result),
                Update::Status(status) => self.status = status,
                Update::Figures(figures) => self.figures = *figures,
                Update::Message(text) => {
                    self.note(text.clone());
                    self.alert = Some(text);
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
        self.finish_restart(ctx);
        // A switch the session has not applied in time fails (the window repaints while one is pending).
        self.switches.expire(Instant::now());
        if let Some(session) = &self.session {
            let (lines, total) = session.log().since(self.log_seen);
            self.log_seen = total;
            let new = !lines.is_empty();
            for line in lines {
                push_line(&mut self.log, line);
            }
            // Worked out while the panel is shown: when a line arrived, and when it was just switched on.
            let wanted = self.memory.layout().is_on(Panel::LogTail);
            if wanted && (new || !self.log_tail_kept) {
                self.log_tail = figures::log_tail(self.log.iter().map(String::as_str), panel::LOG_ENTRIES);
            }
            self.log_tail_kept = wanted;
        }
    }

    /// Starts the session again drawing with `choice` ([`launch::start_with`]), on a thread of its own: the session
    /// thread lets go of the session, the session is stopped, and the next one is started at the outputs' sizes with
    /// the command the devkit was started with. When `choice` does not start, the choice before it is started again.
    fn restart(&mut self, choice: RendererChoice, ctx: &egui::Context) {
        if self.restarting.is_some() {
            return;
        }
        let plan = self.plan.clone();
        let sizes: Vec<((u32, u32), u32)> = self
            .outputs
            .iter()
            .map(|output| (pixel_size(output), output.scale_percent()))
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
        self.views.clear();
        // The next session's outputs start from a blank window, not the old session's last picture, and its buffers are
        // its own.
        for mut texture in std::mem::take(&mut self.textures).into_values() {
            if let Some(egl) = &self.egl {
                texture.release(egl);
            }
            self.spare_textures.push(texture);
        }
        // Keys pressed while the session restarts go nowhere.
        self.seat.attach(None);
        self.display = None;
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
                self.alert = None;
                self.note(format!("{}{}…", label::RESTARTING, choice.label()));
                self.restarting = Some(Restarting { choice, done });
            }
            Err(error) => {
                self.ended = Some(format!("the session could not be started again: {error}"));
            }
        }
    }

    /// Takes a finished restart: the new session goes to the session thread and becomes the display, or the failure is
    /// shown.
    fn finish_restart(&mut self, ctx: &egui::Context) {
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
                let display = session.display();
                connect_display(&display, self.egl.as_ref(), &self.seat, ctx);
                self.display = Some(display);
                self.session = Some(session);
                self.renderer = renderer;
                self.plan.choice = choice;
                self.ended = None;
                if let Some(worker) = &self.worker {
                    worker.attach(link);
                }
                self.alert.clone_from(&restarted.failure);
                if restarted.failure.is_none() {
                    self.note(format!("drawing with {}", renderer_label(renderer, asked)));
                }
            }
            None => {
                let failure = restarted
                    .failure
                    .unwrap_or_else(|| "the session did not start again".to_owned());
                self.alert = None;
                self.ended = Some(failure);
            }
        }
    }

    /// Why the outputs' pictures do not change any more, when they do not: the devkit link ended.
    fn picture_failure(&self) -> Option<String> {
        self.display
            .as_ref()
            .filter(|display| display.ended())
            .map(|_| label::DISPLAY_ENDED.to_owned())
    }

    /// What *Grab input* came to: off, asked for and not kept by the desktop, or kept (its inhibitor is active).
    fn grab_state(&self) -> Grab {
        Grab::of(self.grab, self.flags.grab_active.load(Ordering::Relaxed))
    }

    /// Whether the window's input reaches the session: a compositor took the link and was answered.
    fn input_connected(&self) -> bool {
        self.display.as_ref().is_some_and(DisplayHandle::is_ready)
    }

    /// One output's window: the title bar with the session's menu, and the picture. Answers whether the picture has the
    /// keyboard.
    fn window(&mut self, ui: &mut egui::Ui, viewport: ViewportId, number: u64) -> bool {
        let Some(output) = self.outputs.iter().find(|output| output.number == number).cloned() else {
            return false;
        };
        if viewport != ViewportId::ROOT && ui.input(|input| input.viewport().close_requested()) {
            self.send(SessionCommand::RemoveOutput(number));
        }
        // The devkit's own shortcuts, from any output's window (the key reader keeps them from the session).
        if ui.input_mut(|input| input.consume_shortcut(&STATS_SHORTCUT)) {
            self.memory.toggle();
        }
        let frame = resize_frame(ui);
        let subtitle = self
            .ended
            .as_ref()
            .map(|reason| format!("session gone: {reason}"))
            .or_else(|| self.picture_failure())
            .or_else(|| self.grab_state().label().map(str::to_owned));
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
                self.menu_search.open();
                self.send(SessionCommand::RefreshPlugins);
                self.send(SessionCommand::ReadShortcuts);
            }
            actions_menu(&button).show(|ui| self.menu(ui, &output));
        }
        let keyboard = egui::CentralPanel::default()
            .frame(framed(frame))
            .show(ui, |ui| self.stream_view(ui, viewport, &output, frame))
            .inner;
        if self.run_dialog == Some(number) {
            let focus = std::mem::take(&mut self.run_focus);
            match run_dialog(ui.ctx(), &mut self.command_line, self.run_error.as_deref(), focus) {
                RunOutcome::Open => {}
                RunOutcome::Run => self.launch(),
                RunOutcome::Close => self.run_dialog = None,
            }
        }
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

    /// The menu the title bar's menu button opens ([`actions_menu_ui`]), with a line for each state that is not the
    /// normal one.
    fn menu(&mut self, ui: &mut egui::Ui, output: &DevkitOutput) {
        let number = output.number;
        let mut alerts = Vec::new();
        if let Some(reason) = &self.ended {
            alerts.push((format!("session gone: {reason}"), colour::ERROR));
        }
        if let Some(failure) = self.picture_failure() {
            alerts.push((failure, colour::WARN));
        }
        if let Some(restarting) = &self.restarting {
            alerts.push((
                format!("{}{}…", label::RESTARTING, restarting.choice.label()),
                colour::TEXT_BACKDROP,
            ));
        } else if self.ended.is_none() && !self.input_connected() {
            alerts.push((label::INPUT_NOT_CONNECTED.to_owned(), colour::WARN));
        }
        if self.grab && !self.flags.grab_active.load(Ordering::Relaxed) {
            alerts.push((label::SHORTCUTS_NOT_GRABBED.to_owned(), colour::WARN));
        }
        if let Some(alert) = &self.alert {
            alerts.push((alert.clone(), colour::WARN));
        }
        let mut model = MenuModel {
            output,
            removable: self.outputs.len() > 1,
            can_grab: self.flags.can_grab.load(Ordering::Relaxed),
            grab: self.grab,
            granted: self.flags.grab_active.load(Ordering::Relaxed),
            touch: &mut self.touch,
            chords: &self.chords,
            switches: &self.switches,
            choice: self.plan.choice,
            renderer: self.renderer,
            restarting: self.restarting.is_some(),
            show_log: &mut self.show_log,
            stats: self.memory.state(),
            search: &mut self.menu_search,
            alerts,
        };
        let actions = actions_menu_ui(ui, &mut model);
        let pixels = pixel_size(output);
        for action in actions {
            match action {
                MenuAction::AddOutput => self.send(SessionCommand::AddOutput {
                    width: pixels.0,
                    height: pixels.1,
                    scale_percent: output.scale_percent(),
                }),
                MenuAction::RemoveOutput => self.send(SessionCommand::RemoveOutput(number)),
                MenuAction::Supersample(percent) => self.send(SessionCommand::Supersample { number, percent }),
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
                    self.flags.set_grab(grab);
                    self.memory.set_grab(grab);
                }
                MenuAction::SendKeys(keys) => {
                    if let Some(display) = &self.display {
                        display.chord(&keys);
                    }
                }
                MenuAction::OpenRun => self.open_run(number),
                MenuAction::TogglePlugin(name) => self.toggle_plugin(&name),
                MenuAction::RefreshPlugins => self.send(SessionCommand::RefreshPlugins),
                MenuAction::Renderer(choice) => {
                    let ctx = ui.ctx().clone();
                    self.restart(choice, &ctx);
                }
                MenuAction::Reload => self.send(SessionCommand::Reload),
                MenuAction::Screenshot => self.send(SessionCommand::Screenshot),
                MenuAction::ShowStats(open) => {
                    if open != self.memory.is_open() {
                        self.memory.toggle();
                    }
                }
                MenuAction::Stats(change) => match change {
                    StatsChange::Show(panel, on) => self.memory.set_panel(panel, on),
                    StatsChange::Move(panel, slot) => self.memory.set_slot(panel, slot),
                },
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

    /// Brings each output's newest frame from the devkit link into the output's texture and answers it, so the session
    /// sends the next: a frame in memory is uploaded, one in a GPU buffer is copied on the GPU
    /// ([`OutputTexture::import`]), or refused when the window cannot import it, which moves that output's frames to
    /// memory. It runs in [`eframe::App::logic`], before any window paints and also while the desktop holds the windows'
    /// paints back; the GL context eframe made current stays current between passes.
    fn upload_frames(&mut self, frame: &mut eframe::Frame) {
        let Some(display) = self.display.clone() else {
            return;
        };
        let mut lines = Vec::new();
        for output in &self.outputs {
            let connector = output.connector.as_str();
            let Some(taken) = display.take(connector) else {
                continue;
            };
            let texture = match self.textures.entry(output.number) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let made = match self.spare_textures.pop() {
                        Some(texture) => Ok(texture),
                        None => OutputTexture::new(frame),
                    };
                    match made {
                        Ok(texture) => entry.insert(texture),
                        Err(reason) => {
                            // Nothing can show the frame; the answer keeps the session drawing.
                            display.shown(connector, taken.sequence);
                            note_frame(
                                &mut self.unpainted,
                                self.host_presentation.as_ref(),
                                connector,
                                taken.sequence,
                            );
                            if self.texture_error.as_deref() != Some(reason.as_str()) {
                                lines.push(format!("{connector} cannot be shown: {reason}"));
                                self.texture_error = Some(reason);
                            }
                            continue;
                        }
                    }
                }
            };
            let view = self
                .views
                .entry(output.number)
                .or_insert_with(|| OutputView::new(Instant::now()));
            let began = Instant::now();
            let (width, height, how) = match taken.pixels {
                Pixels::Memory(memory) => {
                    if let Some(egl) = &self.egl {
                        texture.release(egl);
                    }
                    texture.upload(&memory);
                    display.shown(connector, taken.sequence);
                    note_frame(
                        &mut self.unpainted,
                        self.host_presentation.as_ref(),
                        connector,
                        taken.sequence,
                    );
                    view.path = Some(FramePath::Memory);
                    let shape = (memory.width, memory.height);
                    display.recycle(memory.data);
                    (shape.0, shape.1, "upload")
                }
                Pixels::Gpu(gpu) => {
                    let copied = match &self.egl {
                        Some(egl) => texture.import(egl, &gpu),
                        None => Err("the window imports no GPU buffer".to_owned()),
                    };
                    // The copy is submitted, or did not happen: the session may draw into the buffer again.
                    match copied {
                        Ok(()) => {
                            display.shown(connector, taken.sequence);
                            note_frame(
                                &mut self.unpainted,
                                self.host_presentation.as_ref(),
                                connector,
                                taken.sequence,
                            );
                            view.path = Some(FramePath::Gpu);
                        }
                        Err(reason) => {
                            display.refused(connector, taken.sequence);
                            lines.push(format!(
                                "a GPU frame of {connector} cannot be shown, so its frames come in memory: {reason}"
                            ));
                        }
                    }
                    (gpu.width, gpu.height, "copy on the GPU")
                }
            };
            let now = Instant::now();
            view.history.record(now, now - began, display.frames(connector));
            if let Some((fps, ms)) = view.stats.frame(now - began, now) {
                lines.push(format!(
                    "{connector}: {fps:.1} frames/s at {width}x{height}, {ms:.2} ms a frame to {how}"
                ));
            }
        }
        for line in lines {
            self.note(line);
        }
    }

    /// Asks the desktop for the feedback of the paint the root window is about to make, when it holds frames of the
    /// session the desktop has not been asked about: the paint shows them, and the session's clients are told when it
    /// was shown. It runs in [`eframe::App::ui`], before the window commits.
    fn request_presentation(&mut self, frame: &eframe::Frame) {
        let Some(host) = &self.host_presentation else {
            return;
        };
        if self.unpainted.is_empty() {
            return;
        }
        let frames = std::mem::take(&mut self.unpainted);
        if let Some(tag) = host.request(frame) {
            self.painted.insert(tag, frames);
        }
    }

    /// Tells the session what the desktop said: when it showed the frames each answered request covers, and the refresh
    /// rate of the monitor the window is on, for every output whose rate the session was not told yet. It runs in
    /// [`eframe::App::logic`], so an answer reaches the session without waiting for a paint.
    fn follow_presentation(&mut self) {
        let (Some(host), Some(display)) = (&self.host_presentation, &self.display) else {
            return;
        };
        for (tag, shown) in host.take_done() {
            let Some(frames) = self.painted.remove(&tag) else {
                continue;
            };
            // A paint that showed several frames of one output showed the newest of them: the desktop's time is its,
            // and the older ones were shown with no time of their own.
            let mut newest: BTreeMap<&str, u64> = BTreeMap::new();
            for (connector, sequence) in &frames {
                let latest = newest.entry(connector.as_str()).or_insert(*sequence);
                *latest = (*latest).max(*sequence);
            }
            for (connector, sequence) in &frames {
                let said = if newest.get(connector.as_str()) == Some(sequence) {
                    shown.unwrap_or_default()
                } else {
                    Shown::default()
                };
                display.presented(connector, *sequence, said);
            }
        }
        if let Some(refresh) = host.refresh_mhz() {
            for output in &self.outputs {
                let sent = self.refresh_sent.get(&output.connector).copied().unwrap_or(0);
                // One percent is the same rate: a desktop that varies the period a little frame to frame states one.
                if sent.abs_diff(refresh).saturating_mul(100) > refresh {
                    display.refresh(&output.connector, refresh);
                    self.refresh_sent.insert(output.connector.clone(), refresh);
                }
            }
        }
    }

    /// The picture area: the newest frame, the window's size, and the pointer's input. `frame` is the window's rectangle
    /// while its edges resize it; a press there is not the session's. Answers whether the picture has the keyboard.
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
        let (pixels_wide, pixels_high) = pixel_size(output);
        let image = Rect::from_min_size(area.min, Vec2::new(logical(pixels_wide), logical(pixels_high)));
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, Color32::BLACK);
        match (self.textures.get(&number), &self.restarting) {
            (_, Some(restarting)) => waiting(
                &painter,
                area,
                &format!("{}{}…", label::RESTARTING, restarting.choice.label()),
            ),
            (Some(texture), None) => {
                painter.image(
                    texture.id(),
                    image,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                // The session draws its own cursor into its frames: the desktop's is hidden over the picture (an edge
                // that resizes the window sets its own after this).
                if response.hovered()
                    && ui
                        .input(|input| input.pointer.hover_pos())
                        .is_some_and(|pos| image.contains(pos))
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                }
            }
            (None, None) => waiting(&painter, area, label::WAITING_FIRST_FRAME),
        }
        self.paint_hud(ui.ctx(), output, image.intersect(area));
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
        let current = pixel_size(output);
        let matches =
            |size: (u32, u32)| (area.x - logical(size.0)).abs() < 1.0 && (area.y - logical(size.1)).abs() < 1.0;
        if window.last_pixels != current {
            window.last_pixels = current;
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
                    self.send(SessionCommand::Resize {
                        number: output.number,
                        width: wanted.0,
                        height: wanted.1,
                        scale_percent: output.scale_percent(),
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

    /// Sends what the pointer did over the picture this frame to the session over the devkit link, in the output's
    /// logical coordinates (nothing while a restart stops the session). A press over the menu, the stats panel or a
    /// resizing edge stays the devkit's, and so does motion over the menu or the panel unless a press on the picture is
    /// held; the pointer leaving the picture is sent as it leaving the session's outputs.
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
        // In the output's logical coordinates: the picture is in pixels, so its positions are divided by the scale.
        let scale = if output.scale > 0.0 { output.scale } else { 1.0 };
        let place = |pos: Pos2| -> (f64, f64) {
            let local = image.clamp(pos) - image.min;
            let local = Vec2::new(local.x / scale as f32, local.y / scale as f32);
            let max_x = f64::from(output.width.saturating_sub(1));
            let max_y = f64::from(output.height.saturating_sub(1));
            (f64::from(local.x).min(max_x), f64::from(local.y).min(max_y))
        };
        for event in events {
            match event {
                egui::Event::PointerMoved(pos) => {
                    let captured = !window.buttons.is_empty() || window.touching;
                    if (!image.contains(pos) || !hovered) && !captured {
                        if std::mem::take(&mut window.inside) {
                            sent.push(PointerInput::Leave);
                        }
                        continue;
                    }
                    let (x, y) = place(pos);
                    if touch && window.touching {
                        sent.push(PointerInput::TouchMotion { x, y });
                    } else if !touch {
                        window.inside = true;
                        sent.push(PointerInput::Motion { x, y });
                    }
                }
                egui::Event::PointerGone => {
                    if window.buttons.is_empty() && !window.touching && std::mem::take(&mut window.inside) {
                        sent.push(PointerInput::Leave);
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
                            sent.push(PointerInput::TouchDown { x, y });
                        } else if window.buttons.insert(code) {
                            window.inside = true;
                            sent.push(PointerInput::Motion { x, y });
                            sent.push(PointerInput::Button { code, pressed: true });
                        }
                    } else if window.touching && button == egui::PointerButton::Primary {
                        window.touching = false;
                        sent.push(PointerInput::TouchUp { x, y });
                    } else if window.buttons.remove(&code) {
                        sent.push(PointerInput::Motion { x, y });
                        sent.push(PointerInput::Button { code, pressed: false });
                    }
                }
                egui::Event::MouseWheel { unit, delta, phase, .. } if hovered => {
                    // egui's delta moves the content; the session's scroll moves the view, the other way.
                    match unit {
                        egui::MouseWheelUnit::Line => sent.push(PointerInput::Wheel {
                            dx: detents(-delta.x),
                            dy: detents(-delta.y),
                        }),
                        egui::MouseWheelUnit::Point => sent.push(PointerInput::Smooth(-delta)),
                        egui::MouseWheelUnit::Page => sent.push(PointerInput::Smooth(-delta * image.size())),
                    }
                    if phase == egui::TouchPhase::End {
                        sent.push(PointerInput::SmoothEnd);
                    }
                }
                _ => {}
            }
        }
        if response.has_focus() {
            // Tab, the arrows and Escape belong to the session while the picture has the keyboard.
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
        if let Some(display) = &self.display {
            for input in sent {
                deliver_link(display, &output.connector, &mut window.scroll, input);
            }
        }
    }

    /// Opens the run dialog over output `number`'s window, its field taking the keyboard.
    fn open_run(&mut self, number: u64) {
        self.run_dialog = Some(number);
        self.run_focus = true;
        self.run_error = None;
    }

    /// Runs the run dialog's command line in the session: the dialog closes when it started, and says why when it did
    /// not.
    fn launch(&mut self) {
        let line = self.command_line.trim().to_owned();
        if line.is_empty() {
            return;
        }
        let Some(session) = &self.session else {
            self.run_error = Some(format!("`{line}` could not be run: the session is not running"));
            return;
        };
        match session.launch(&line) {
            Ok(_) => {
                self.run_dialog = None;
                self.run_error = None;
                self.command_line.clear();
            }
            Err(error) => self.run_error = Some(format!("`{line}` could not be run: {error}")),
        }
    }

    /// The stats overlay over `area` (the output's picture), while it is shown: it paints only, so every press and key
    /// over it still goes to the session.
    fn paint_hud(&self, ctx: &egui::Context, output: &DevkitOutput, area: Rect) {
        if !self.memory.is_open() {
            return;
        }
        let stream = self.views.get(&output.number);
        let draw: Vec<f32> = stream.map_or_else(Vec::new, |stream| stream.draw.iter().copied().collect());
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let view = HudView {
            output: output.lines(),
            refresh: output.refresh(),
            history: stream.map(|stream| &stream.history),
            path: stream.and_then(|stream| stream.path),
            cpu: self.panel.cpu(),
            now: Instant::now(),
            frames: output.frames,
            renderer: output.renderer.as_ref(),
            status: &self.status,
            home: home.as_deref(),
            gpu_asked: matches!(
                self.plan.choice,
                RendererChoice::Auto | RendererChoice::Fixed(Renderer::Gles | Renderer::Vulkan)
            ),
            grab: self.grab_state(),
            layout: self.memory.layout(),
            gpu_memory: output.gpu_memory,
            figures: &self.figures,
            draw_history: &draw,
            log: &self.log_tail,
        };
        crate::panel::paint(ctx, area, &view);
    }
}

impl eframe::App for Devkit {
    /// What keeps the session going whether or not the window paints: the session thread's news, and each output's
    /// newest frame taken and answered. eframe runs it before every `ui`, and on its own, about four times a second,
    /// while the desktop sends the window no frame callbacks (a window it does not show, or one whose callback it holds
    /// after an interactive resize), when `ui` does not run. The session shows one frame at a time and draws the next
    /// only once the devkit answered it, so answering frames only in `ui` would stop the whole session, its clients and
    /// its picture, until the desktop paints the window again.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.drain(ctx);
        self.upload_frames(frame);
        self.follow_presentation();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.request_presentation(frame);
        if self.switches.any_pending() {
            ui.ctx().request_repaint_after(SWITCH_POLL);
        }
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
            let wanted = native_title(output, self.grab_state());
            if wanted != self.root_title {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Title(wanted.clone()));
                self.root_title = wanted;
            }
        }
        let open = self.memory.is_open();
        if open {
            let root_pid = self.session.as_ref().and_then(NestedSession::pid);
            self.panel.tick(&ctx, Instant::now(), root_pid, self.memory.layout());
        }
        if let Err(line) = self.memory.save() {
            self.note(line);
        }
        if self.status_watched != Some(open) {
            self.send(SessionCommand::WatchStatus(open));
            self.status_watched = Some(open);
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
            let builder = window_builder(&native_title(&output, self.grab_state()), initial);
            keyboard |= ctx.show_viewport_immediate(viewport, builder, |ui, _| self.window(ui, viewport, number));
        }
        if self.show_log {
            let builder = window_builder(label::LOG_TITLE, Vec2::new(720.0, 360.0));
            ctx.show_viewport_immediate(ViewportId::from_hash_of("gnoblin-devkit-log"), builder, |ui, _| {
                self.log_window(ui)
            });
        }
        self.flags.set_forward(keyboard);
    }
}

impl Drop for Devkit {
    fn drop(&mut self) {
        // The key reader first (it uses winit's display), then the session thread, then, as the fields drop, the
        // session and its link.
        self.host = None;
        self.seat.attach(None);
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

/// The title bar's button in slot `index` of `bar` ([`bar_slot`]): its glyph, a faint highlight of its whole area under
/// the pointer, and the pressed fill while it is held down or while the popup it opened (the actions menu) is open.
fn bar_button(ui: &mut egui::Ui, bar: Rect, index: u8, icon: Icon, fg: Color32, hint: &str) -> egui::Response {
    let rect = bar_slot(bar, index);
    let id = ui.scope_id().with(("bar-button", index));
    let response = ui.interact(rect, id, Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    if let Some(fill) = bar_fill(response.is_pointer_button_down_on(), open, response.hovered()) {
        ui.painter().rect_filled(rect, 0.0, fill);
    }
    paint_icon(ui.painter(), rect.center(), icon, fg);
    response.on_hover_text(hint)
}

/// A title bar button's fill: pressed while held down or while its menu is open, the hover highlight under the
/// pointer, none otherwise.
fn bar_fill(held: bool, menu_open: bool, hovered: bool) -> Option<Color32> {
    if held || menu_open {
        Some(colour::PRESSED)
    } else if hovered {
        Some(colour::HOVER)
    } else {
        None
    }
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

/// Whole 120ths of a detent, already truncated, as the link's scroll counts them.
#[allow(clippy::cast_possible_truncation)]
fn whole_steps(steps: f32) -> i32 {
    steps.clamp(-1.0e6, 1.0e6) as i32
}

/// What the pointer did over an output's picture, in the output's logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PointerInput {
    /// The pointer moved to `(x, y)`.
    Motion { x: f64, y: f64 },
    /// The pointer left the picture.
    Leave,
    /// The evdev button `code` was pressed or released.
    Button { code: u32, pressed: bool },
    /// A wheel scroll by `(dx, dy)` 120ths of a detent.
    Wheel { dx: i32, dy: i32 },
    /// A smooth scroll by this many logical pixels.
    Smooth(Vec2),
    /// The end of a smooth scroll.
    SmoothEnd,
    /// The emulated touch point went down at `(x, y)`.
    TouchDown { x: f64, y: f64 },
    /// The emulated touch point moved to `(x, y)`.
    TouchMotion { x: f64, y: f64 },
    /// The emulated touch point was lifted at `(x, y)`.
    TouchUp { x: f64, y: f64 },
}

/// Sends `input` over output `connector` to the session over the devkit link. A smooth scroll goes as the whole 120ths
/// of a detent it adds up to ([`POINTS_PER_DETENT`]), and the rest, kept in `scroll`, goes with the next.
fn deliver_link(display: &DisplayHandle, connector: &str, scroll: &mut Vec2, input: PointerInput) {
    match input {
        PointerInput::Motion { x, y } => display.motion(connector, x, y),
        PointerInput::Leave => display.leave(),
        PointerInput::Button { code, pressed } => display.button(code, pressed),
        PointerInput::Wheel { dx, dy } => display.axis(dx, dy),
        PointerInput::Smooth(delta) => {
            *scroll += delta * (DETENT / POINTS_PER_DETENT);
            let whole = Vec2::new(scroll.x.trunc(), scroll.y.trunc());
            *scroll -= whole;
            display.axis(whole_steps(whole.x), whole_steps(whole.y));
        }
        PointerInput::SmoothEnd => *scroll = Vec2::ZERO,
        PointerInput::TouchDown { x, y } => display.touch(connector, TouchPhase::Down, x, y),
        PointerInput::TouchMotion { x, y } => display.touch(connector, TouchPhase::Motion, x, y),
        PointerInput::TouchUp { x, y } => display.touch(connector, TouchPhase::Up, x, y),
    }
}

/// Makes `display`, a started session's devkit link, the window's: the session draws its frames in the GPU formats
/// `egl` imports (none: in memory), a frame repaints the root window once ([`repaint_for_frame`], which uploads every
/// output's frames), and the host keyboard's keys, keymap and modifiers go to it through `seat`.
fn connect_display(display: &DisplayHandle, egl: Option<&Egl>, seat: &HostSeat, ctx: &egui::Context) {
    let ctx = ctx.clone();
    display.set_repaint(move || repaint_for_frame(&ctx));
    display.set_formats(egl.map(Egl::formats).unwrap_or_default());
    seat.attach(Some(display.clone()));
}

/// The wait egui is asked to repaint after when a frame arrives: the shortest that is not zero. egui answers a request
/// with no wait with two passes (the second "to give some things time to settle"), and the second takes no frame
/// unless the session's next one came in time, so while the session draws slower than the window refreshes, the window
/// would lay out, tessellate and draw most pictures twice. A request with any wait is one pass; eframe runs it as soon
/// as it is due, which this one is at once.
const FRAME_REPAINT: Duration = Duration::from_nanos(1);

/// Repaints the root window, which takes the frames the link has, once.
fn repaint_for_frame(ctx: &egui::Context) {
    ctx.request_repaint_after_for(FRAME_REPAINT, ViewportId::ROOT);
}

/// The most frames kept for a paint that has not come: a window the desktop holds back keeps uploading frames and
/// asks for no feedback, and the oldest are forgotten.
const MAX_UNPAINTED: usize = 64;

/// Notes that frame `sequence` of `connector` was uploaded, for the next paint's presentation feedback. It notes
/// nothing without the desktop's presentation.
fn note_frame(unpainted: &mut Vec<(String, u64)>, host: Option<&HostPresentation>, connector: &str, sequence: u64) {
    if host.is_none() {
        return;
    }
    if unpainted.len() >= MAX_UNPAINTED {
        unpainted.remove(0);
    }
    unpainted.push((connector.to_owned(), sequence));
}

/// A logical side, in points, as whole logical pixels no smaller than [`MIN_LOGICAL`].
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn side(points: f32) -> u32 {
    // Clamped to [MIN_LOGICAL, MAX_SIDE] first, so the cast keeps the value.
    points.round().clamp(MIN_LOGICAL, logical(crate::MAX_SIDE)) as u32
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
    fn a_scale_keeps_the_pixel_size_and_sizes_round_within_the_output_limits() {
        let rescaled = scale_action((1280, 800), 200);
        assert_eq!(
            rescaled,
            MenuAction::Resize {
                width: 1280,
                height: 800,
                scale_percent: 200
            },
            "a scale keeps the pixel size, so the logical size becomes pixels / scale"
        );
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
            kind: "native".to_owned(),
        }
    }

    /// What one frame of the menu showed.
    struct MenuFrame {
        button: Rect,
        open: bool,
        /// The menu's frame.
        menu: Rect,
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
            menu: Rect::NOTHING,
            rows: Vec::new(),
        };
        let mut changed = None;
        let mut output = ctx.run_ui(input, |ui| {
            ui.add_space(20.0);
            let button = ui.button(label::MENU_HINT);
            shown.button = button.rect;
            let menu = actions_menu(&button).show(|ui| {
                list_menu(ui, &[Row::new(label::REFRESH)], |ui, list| {
                    plugin_menu(ui, list, switches)
                })
                .0
            });
            shown.open = menu.is_some();
            shown.menu = menu.as_ref().map_or(Rect::NOTHING, |menu| menu.response.rect);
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
    fn a_frame_from_the_session_repaints_the_window_once() {
        let ctx = egui::Context::default();
        let pass = |paint: &dyn Fn(&egui::Context)| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| paint(ui.ctx()));
            output.textures_delta.clear();
            output.viewport_output[&ViewportId::ROOT].repaint_delay
        };
        // A new context runs a pass or two of its own first.
        let settled = (0..4).any(|_| pass(&|_| {}) == Duration::MAX);
        assert!(settled, "a context with nothing to do stops repainting");

        repaint_for_frame(&ctx);
        assert!(ctx.has_requested_repaint(), "a frame between passes asks for one");
        assert_eq!(
            pass(&|_| {}),
            Duration::MAX,
            "the pass that takes the frame asks for no second one"
        );

        assert_eq!(
            pass(&repaint_for_frame),
            FRAME_REPAINT,
            "a frame that arrives during a pass gets the next pass"
        );
        assert_eq!(pass(&|_| {}), Duration::MAX, "and only that one");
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
            supersample: 1.0,
            mode: "1280x800@60.000".to_owned(),
            frames: None,
            renderer: None,
            gpu_memory: None,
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

    /// The menu model of the tests: an output, the plugins, and the overlay shown at the top right in full.
    fn model<'a>(
        output: &'a DevkitOutput,
        switches: &'a PluginSwitches,
        touch: &'a mut bool,
        log: &'a mut bool,
        search: &'a mut MenuSearch,
        alerts: Vec<(String, Color32)>,
    ) -> MenuModel<'a> {
        MenuModel {
            output,
            removable: false,
            can_grab: true,
            grab: true,
            granted: true,
            touch,
            chords: &[],
            switches,
            choice: RendererChoice::Config,
            renderer: Some(Renderer::Software),
            restarting: false,
            show_log: log,
            stats: DevkitState {
                open: true,
                grab: true,
                ..DevkitState::default()
            },
            search,
            alerts,
        }
    }

    #[test]
    fn the_menu_is_short_grouped_and_has_a_search_field_and_no_dead_row() {
        let output = test_output();
        let mut switches = PluginSwitches::default();
        switches.report(vec![plugin("dock", "running"), plugin("launcher", "disabled")]);
        let (mut touch, mut log) = (false, true);
        let mut search = MenuSearch::default();
        let (_, drawn) = open_menu(1.0, |ui| {
            actions_menu_ui(
                ui,
                &mut model(&output, &switches, &mut touch, &mut log, &mut search, Vec::new()),
            );
        });
        let texts: Vec<&str> = drawn.iter().map(|(text, ..)| text.as_str()).collect();
        assert_eq!(
            texts,
            [
                label::SEARCH_HINT,
                label::SCREENSHOT,
                label::RELOAD,
                label::RUN_COMMAND,
                label::OUTPUTS,
                label::GRAB_ON,
                label::INPUT,
                "1/2 on",
                label::PLUGINS,
                "Software",
                label::RENDERER,
                label::SHOW_LOG,
                label::STATS_SHORTCUT,
                label::SHOW_STATS,
                "10 shown",
                stats_menu::label::STATS,
            ],
            "the search field, then the rows in order (a row paints its state, then its label); no header, no Remove \
             output, no status footer"
        );

        // A state that is not the normal one gets one short line, under a rule; the normal states get none.
        let alerts = vec![(label::SHORTCUTS_NOT_GRABBED.to_owned(), colour::WARN)];
        let (_, drawn) = open_menu(1.0, |ui| {
            actions_menu_ui(
                ui,
                &mut model(&output, &switches, &mut touch, &mut log, &mut search, alerts.clone()),
            );
        });
        assert_eq!(
            drawn.last().map(|(text, ..)| text.as_str()),
            Some(label::SHORTCUTS_NOT_GRABBED)
        );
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
            let (mut touch, mut log) = (false, true);
            let mut search = MenuSearch::default();
            let alerts = vec![
                (label::INPUT_NOT_CONNECTED.to_owned(), colour::WARN),
                (LONG_STATUS.to_owned(), colour::WARN),
            ];
            let (menu, drawn) = open_menu(scale, |ui| {
                actions_menu_ui(
                    ui,
                    &mut model(&output, &switches, &mut touch, &mut log, &mut search, alerts.clone()),
                );
            });
            assert_fits("the actions menu", scale, menu, &drawn, &[LONG_STATUS]);

            let (menu, drawn) = open_menu(scale, |ui| {
                list_menu(ui, &[], |ui, list| outputs_menu(ui, list, &output, true));
            });
            assert_fits("Outputs", scale, menu, &drawn, &[]);
            for text in [
                "HEADLESS-1  1280x800@60  scale 1.00  supersample 1.00",
                "            logical 1280x800  render 1280x800 @1.00",
                label::SIZE,
                label::SCALE,
                label::SUPERSAMPLE,
                label::SUPERSAMPLE_OFF,
                "1.25x",
                "1.5x",
                "2x",
                label::ADD_OUTPUT,
                label::REMOVE_OUTPUT,
                "125 %",
            ] {
                assert!(
                    drawn.iter().any(|(drawn, ..)| drawn == text),
                    "{text:?} in Outputs at {scale}: the menu is {menu:?}, drawn {:?}",
                    drawn
                        .iter()
                        .map(|(text, rect, ..)| (text.as_str(), rect.top()))
                        .collect::<Vec<_>>()
                );
            }
            let (_, drawn) = open_menu(scale, |ui| {
                list_menu(ui, &[], |ui, list| outputs_menu(ui, list, &output, false));
            });
            assert!(
                !drawn.iter().any(|(text, ..)| text == label::REMOVE_OUTPUT),
                "the last output offers no Remove output"
            );

            let grab = GrabState {
                offered: true,
                on: true,
                granted: false,
            };
            let (menu, drawn) = open_menu(scale, |ui| {
                list_menu(ui, &[], |ui, list| input_menu(ui, list, grab, &mut touch, &[]));
            });
            assert_fits("Input", scale, menu, &drawn, &[]);
            assert!(
                drawn.iter().any(|(text, ..)| text == label::GRAB_REFUSED),
                "a grab switched on that the desktop did not grant says so beside its check"
            );

            let chords = chords::menu(&[chords::Shortcut {
                name: "lock".to_owned(),
                binding: "Super+Shift+Escape".to_owned(),
            }]);
            let (menu, drawn) = open_menu(scale, |ui| {
                list_menu(ui, &[], |ui, list| send_keys_menu(ui, list, &chords));
            });
            assert_fits("Send keys", scale, menu, &drawn, &[]);
            for chord in &chords {
                assert!(
                    drawn.iter().any(|(text, ..)| *text == chord.name),
                    "{} in Send keys",
                    chord.name
                );
                if let Some(action) = &chord.action {
                    assert!(
                        drawn.iter().any(|(text, ..)| text == action),
                        "{action:?} beside {}",
                        chord.name
                    );
                }
            }

            let (menu, drawn) = open_menu(scale, |ui| {
                list_menu(ui, &[Row::new(label::REFRESH)], |ui, list| {
                    plugin_menu(ui, list, &switches)
                });
            });
            assert_fits("Plugins", scale, menu, &drawn, &[LONG_PLUGIN]);
            assert!(
                drawn.iter().any(|(text, ..)| text == label::SWITCHING_OFF),
                "the pending switch's state is drawn whole"
            );

            let (menu, drawn) = open_menu(scale, |ui| {
                list_menu(ui, &[], |ui, list| {
                    renderer_menu(ui, list, RendererChoice::Config, Some(Renderer::Software))
                });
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
        let (mut touch, mut log) = (false, false);
        let mut search = MenuSearch::default();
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
                    actions_menu_ui(
                        ui,
                        &mut model(&output, &switches, &mut touch, &mut log, &mut search, Vec::new()),
                    )
                });
                actions = shown.map(|shown| shown.inner).unwrap_or_default();
            });
            output_frame.textures_delta.clear();
            actions
        };
        frame(Vec::new(), true);
        frame(Vec::new(), true);
        // Down from the menu button enters the menu at its first stop, the search field; Down moves to the first row
        // and Down again to the second, and Enter picks it.
        for _ in 0..3 {
            frame(vec![key(egui::Key::ArrowDown)], false);
            frame(Vec::new(), false);
        }
        let picked = frame(vec![key(egui::Key::Enter)], false);
        assert_eq!(picked, vec![MenuAction::Reload]);
    }

    /// A press of `key`.
    fn press(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// `text` typed.
    fn typed(text: &str) -> egui::Event {
        egui::Event::Text(text.to_owned())
    }

    /// What one frame of a [`MenuWindow`] showed.
    struct Seen {
        button: Rect,
        open: bool,
        /// The menu's frame.
        menu: Rect,
        /// Each text drawn, but the button's.
        texts: Vec<(String, Rect, usize, bool)>,
        /// The row with the keyboard focus (its highlight), and what it is clipped to.
        focused: Option<(Rect, Rect)>,
        /// Whether the host keyboard's keys would go to the session: its picture has the focus.
        forward: bool,
    }

    impl Seen {
        fn has(&self, text: &str) -> bool {
            self.texts.iter().any(|(drawn, ..)| drawn == text)
        }

        /// The label of the row with the keyboard focus.
        fn focused_label(&self) -> Option<&str> {
            let (row, _) = self.focused?;
            self.texts
                .iter()
                .filter(|(_, rect, ..)| row.contains(rect.center()))
                .min_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x))
                .map(|(text, ..)| text.as_str())
        }

        /// Whether the row with the keyboard focus is wholly inside the area it scrolls in.
        fn focused_in_view(&self) -> bool {
            self.focused
                .is_some_and(|(row, clip)| row.top() >= clip.top() - 0.5 && row.bottom() <= clip.bottom() + 0.5)
        }
    }

    /// The row highlight of the keyboard focus (not the menu button's): its rectangle and its clip.
    fn focused_row(output: &egui::FullOutput, button: Rect) -> Option<(Rect, Rect)> {
        fn walk(shape: &egui::Shape, clip: Rect, button: Rect, found: &mut Option<(Rect, Rect)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, clip, button, found)),
                egui::Shape::Rect(rect)
                    if rect.fill == colour::HOVER
                        && (rect.rect.height() - style::ROW_HEIGHT).abs() < 0.5
                        && !rect.rect.intersects(button) =>
                {
                    *found = Some((rect.rect, clip));
                }
                _ => {}
            }
        }
        let mut found = None;
        for clipped in &output.shapes {
            walk(&clipped.shape, clipped.clip_rect, button, &mut found);
        }
        found
    }

    /// The whole actions menu in a window, frame by frame: the menu button at the window's right end, the plugins'
    /// switches, and a picture that has the keyboard (where the host's keys would go) until the menu takes it.
    struct MenuWindow {
        ctx: egui::Context,
        size: Vec2,
        output: DevkitOutput,
        switches: PluginSwitches,
        chords: Vec<Chord>,
        touch: bool,
        log: bool,
        search: MenuSearch,
        picture: egui::Id,
        focus_picture: bool,
        /// Every action the menu asked for.
        asked: Vec<MenuAction>,
    }

    impl MenuWindow {
        /// A window of `size` whose session has `plugins` plugins: *dock*, *launcher*, *window-menu* and the rest
        /// *plugin-01* on.
        fn new(plugins: usize, size: Vec2) -> Self {
            let ctx = egui::Context::default();
            ctx.set_fonts(fonts());
            style::apply(&ctx);
            let mut list = vec![
                plugin("dock", "running"),
                plugin("launcher", "disabled"),
                plugin("window-menu", "running"),
            ];
            list.extend(
                (1..=plugins.saturating_sub(3)).map(|number| plugin(&format!("plugin-{number:02}"), "running")),
            );
            let mut switches = PluginSwitches::default();
            switches.report(list);
            Self {
                ctx,
                size,
                output: test_output(),
                switches,
                chords: chords::menu(&[]),
                touch: false,
                log: false,
                search: MenuSearch::default(),
                picture: egui::Id::unique("picture"),
                focus_picture: true,
                asked: Vec::new(),
            }
        }

        /// One frame with `events`; applies what a click on a plugin asked, as the window does.
        fn frame(&mut self, events: Vec<egui::Event>) -> Seen {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..egui::RawInput::default()
            };
            let mut seen = Seen {
                button: Rect::NOTHING,
                open: false,
                menu: Rect::NOTHING,
                texts: Vec::new(),
                focused: None,
                forward: false,
            };
            let mut actions = Vec::new();
            let (size, picture) = (self.size, self.picture);
            let focus_picture = std::mem::take(&mut self.focus_picture);
            let mut output = self.ctx.run_ui(input, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(size.x - 150.0);
                    let button = ui.button(label::MENU_HINT);
                    seen.button = button.rect;
                    if button.clicked() {
                        button.request_focus();
                        self.search.open();
                    }
                    let shown = actions_menu(&button).show(|ui| {
                        let mut model = MenuModel {
                            output: &self.output,
                            removable: false,
                            can_grab: true,
                            grab: false,
                            granted: false,
                            touch: &mut self.touch,
                            chords: &self.chords,
                            switches: &self.switches,
                            choice: RendererChoice::Config,
                            renderer: Some(Renderer::Software),
                            restarting: false,
                            show_log: &mut self.log,
                            stats: DevkitState {
                                open: false,
                                grab: false,
                                ..DevkitState::default()
                            },
                            search: &mut self.search,
                            alerts: Vec::new(),
                        };
                        actions_menu_ui(ui, &mut model)
                    });
                    seen.open = shown.is_some();
                    if let Some(shown) = shown {
                        seen.menu = shown.response.rect;
                        actions = shown.inner;
                    }
                });
                let at = Rect::from_min_size(Pos2::new(10.0, 40.0), Vec2::new(200.0, 60.0));
                let response = ui.interact(at, picture, Sense::click_and_drag());
                if focus_picture {
                    response.request_focus();
                }
                seen.forward = response.has_focus();
            });
            output.textures_delta.clear();
            seen.texts = texts(&output);
            seen.texts.retain(|(text, ..)| text != label::MENU_HINT);
            seen.focused = focused_row(&output, seen.button);
            for action in &actions {
                if let MenuAction::TogglePlugin(name) = action {
                    self.switches.toggle(name, Instant::now());
                }
            }
            self.asked.extend(actions);
            seen
        }

        /// Frames with nothing happening, enough for a menu to open, a scroll to end, a focus to move.
        fn settle(&mut self) -> Seen {
            let mut seen = self.frame(Vec::new());
            for _ in 0..30 {
                seen = self.frame(Vec::new());
            }
            seen
        }

        /// `events` in one frame, then the frames after it.
        fn send(&mut self, events: Vec<egui::Event>) -> Seen {
            self.frame(events);
            self.settle()
        }

        /// Clicks the menu button, as a person opens the menu.
        fn open(&mut self) -> Seen {
            let at = self.settle().button.center();
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            self.frame(vec![egui::Event::PointerMoved(at), button(true)]);
            self.frame(vec![button(false)]);
            self.settle()
        }

        /// Empties the field and types `text` in it.
        fn search_for(&mut self, text: &str) -> Seen {
            for _ in 0..self.search.query().chars().count() {
                self.send(vec![press(egui::Key::Backspace)]);
            }
            self.send(vec![typed(text)])
        }
    }

    #[test]
    fn typing_narrows_every_section_by_label_and_hides_the_sections_without_a_match() {
        let mut window = MenuWindow::new(40, Vec2::new(1000.0, 800.0));
        let seen = window.open();
        assert!(seen.open);
        assert!(seen.has(label::SCREENSHOT), "nothing typed: the menu's own rows");
        assert!(!seen.has("dock"), "the plugins are in their submenu");
        assert!(seen.has(label::SEARCH_HINT), "the field asks for a search");

        // The field has the keyboard as the menu opens, so typed text lands in it; the case does not matter.
        let seen = window.send(vec![typed("DOCK")]);
        assert_eq!(window.search.query(), "DOCK");
        assert!(
            seen.has("dock") && seen.has(label::PLUGINS),
            "the plugin, under its header"
        );
        for gone in [
            "launcher",
            label::SCREENSHOT,
            label::ACTIONS,
            label::OUTPUTS_SIZE,
            label::INPUT,
            label::RENDERER,
        ] {
            assert!(!seen.has(gone), "{gone:?} does not match DOCK");
        }

        let seen = window.search_for("1280");
        assert!(
            seen.has(label::OUTPUTS_SIZE) && seen.has("1280 × 800"),
            "a size, under its header"
        );
        assert!(!seen.has("1024 × 768") && !seen.has("dock") && !seen.has(label::PLUGINS));

        let seen = window.search_for("soft");
        assert!(seen.has(label::RENDERER) && seen.has("Software"), "a renderer choice");
        assert!(!seen.has("OpenGL ES") && !seen.has(label::OUTPUTS_SIZE));

        let seen = window.search_for("super");
        assert!(seen.has(label::SEND_KEYS) && seen.has("Super+L"), "the chords");
        assert!(!seen.has(label::PLUGINS) && !seen.has(label::RENDERER));

        let seen = window.search_for("grab");
        assert!(seen.has(label::INPUT) && seen.has(label::GRAB_INPUT), "an input switch");
        assert!(!seen.has(label::SEND_KEYS));

        let seen = window.search_for("chart");
        assert!(
            seen.has(stats_menu::label::STATS) && seen.has("Frame chart") && seen.has("CPU chart"),
            "the overlay's panels, under the Stats header"
        );
        assert!(!seen.has(label::INPUT) && !seen.has(label::PLUGINS));

        let seen = window.search_for("show");
        assert!(
            seen.has(label::SHOW_LOG) && seen.has(label::SHOW_STATS) && seen.has(label::ACTIONS),
            "the actions"
        );

        let seen = window.search_for("window menu");
        assert!(seen.has("window-menu"), "every word, not the phrase");

        let seen = window.search_for("zzz");
        assert!(seen.has(label::NO_MATCH), "{:?}", seen.texts);
        for header in [
            label::ACTIONS,
            label::PLUGINS,
            label::INPUT,
            label::RENDERER,
            label::OUTPUTS_SIZE,
        ] {
            assert!(!seen.has(header), "no section is left with no row: {header:?}");
        }
    }

    #[test]
    fn enter_picks_the_only_or_the_first_match_and_nothing_when_nothing_matches() {
        let mut window = MenuWindow::new(40, Vec2::new(1000.0, 800.0));
        window.open();
        window.send(vec![press(egui::Key::Enter)]);
        assert!(window.asked.is_empty(), "nothing typed: nothing to pick");

        window.send(vec![typed("zzz")]);
        window.send(vec![press(egui::Key::Enter)]);
        assert!(window.asked.is_empty(), "no match: nothing to pick");

        window.search_for("window-menu");
        let seen = window.send(vec![press(egui::Key::Enter)]);
        assert_eq!(window.asked, [MenuAction::TogglePlugin("window-menu".to_owned())]);
        assert!(
            seen.open && window.search.query() == "window-menu",
            "a switch keeps the menu and the search"
        );

        // Several match: the first, which is in the order of the menu (the actions come first).
        window.search_for("o");
        window.send(vec![press(egui::Key::Enter)]);
        assert_eq!(
            window.asked.last(),
            Some(&MenuAction::Screenshot),
            "Screenshot is the first row with an o"
        );
        assert!(!window.send(Vec::new()).open, "an action closes the menu");

        let mut window = MenuWindow::new(40, Vec2::new(1000.0, 800.0));
        window.open();
        window.send(vec![typed("reload")]);
        window.send(vec![press(egui::Key::Enter)]);
        assert_eq!(window.asked, [MenuAction::Reload]);
    }

    #[test]
    fn escape_clears_the_search_first_and_then_closes_the_menu() {
        let mut window = MenuWindow::new(40, Vec2::new(1000.0, 800.0));
        window.open();
        window.send(vec![typed("dock")]);
        let seen = window.send(vec![press(egui::Key::Escape)]);
        assert!(seen.open, "the first Escape leaves the menu open");
        assert_eq!(window.search.query(), "");
        assert!(seen.has(label::SCREENSHOT), "the whole menu is back");

        window.send(vec![typed("x")]);
        assert_eq!(window.search.query(), "x", "the field kept the keyboard");
        window.send(vec![press(egui::Key::Escape)]);
        let seen = window.send(vec![press(egui::Key::Escape)]);
        assert!(!seen.open, "the next one closes it");
    }

    #[test]
    fn keys_typed_in_the_menu_never_reach_the_session() {
        let mut window = MenuWindow::new(40, Vec2::new(1000.0, 800.0));
        assert!(window.settle().forward, "before the menu: the picture has the keyboard");
        let seen = window.open();
        assert!(
            seen.open && !seen.forward,
            "the menu took the keyboard from the picture"
        );
        for events in [
            vec![typed("do")],
            vec![press(egui::Key::Backspace)],
            vec![press(egui::Key::ArrowDown)],
            vec![press(egui::Key::PageDown)],
            vec![press(egui::Key::Home)],
            vec![press(egui::Key::End)],
            vec![press(egui::Key::ArrowUp)],
            vec![typed("c")],
        ] {
            let seen = window.send(events.clone());
            assert!(!seen.forward, "{events:?} went to the picture");
        }
        assert_eq!(
            window.search.query(),
            "dc",
            "text typed in the menu is the search's, wherever the keyboard is"
        );
        assert!(window.asked.is_empty());
    }

    #[test]
    fn text_typed_while_a_row_has_the_keyboard_goes_to_the_field() {
        let mut window = MenuWindow::new(40, Vec2::new(1000.0, 800.0));
        window.open();
        let seen = window.send(vec![press(egui::Key::ArrowDown)]);
        assert_eq!(
            seen.focused_label(),
            Some(label::SCREENSHOT),
            "Down from the field: the first row"
        );
        window.send(vec![typed("re")]);
        assert_eq!(window.search.query(), "re");
        // Space picks the row that has the keyboard; it is not text for the field.
        let seen = window.send(vec![press(egui::Key::ArrowDown)]);
        assert!(seen.focused.is_some());
        window.send(vec![typed(" ")]);
        assert_eq!(window.search.query(), "re");
        let seen = window.send(vec![typed("l")]);
        assert_eq!(window.search.query(), "rel");
        assert!(seen.has(label::RELOAD) && !seen.has(label::SCREENSHOT));
    }

    #[test]
    fn a_search_taller_than_the_window_scrolls_and_the_keys_keep_the_focused_row_in_view() {
        let mut window = MenuWindow::new(40, Vec2::new(900.0, 400.0));
        window.open();
        let seen = window.send(vec![typed("plugin-")]);
        assert!(
            seen.menu.bottom() <= 400.0,
            "the menu is no taller than the window: {:?}",
            seen.menu
        );
        assert!(
            seen.has("plugin-01") && !seen.has("plugin-37"),
            "the end of the list is out of view"
        );

        let seen = window.send(vec![press(egui::Key::End)]);
        assert_eq!(seen.focused_label(), Some("plugin-37"), "End: the last row");
        assert!(seen.focused_in_view());
        let seen = window.send(vec![press(egui::Key::Home)]);
        assert_eq!(seen.focused_label(), Some("plugin-01"), "Home: the first");
        assert!(seen.focused_in_view());

        let seen = window.send(vec![press(egui::Key::PageDown)]);
        let paged: usize = seen
            .focused_label()
            .and_then(|text| text[7..].parse().ok())
            .expect("a plugin row");
        assert!(
            (3..37).contains(&paged),
            "Page Down: a page on, not a row: plugin-{paged:02}"
        );
        assert!(seen.focused_in_view());
        let seen = window.send(vec![press(egui::Key::PageUp)]);
        assert_eq!(seen.focused_label(), Some("plugin-01"), "Page Up: back a page");

        // The arrow keys walk the whole list, and the focused row never leaves the window.
        for number in 2..=37 {
            let seen = window.send(vec![press(egui::Key::ArrowDown)]);
            assert_eq!(seen.focused_label(), Some(format!("plugin-{number:02}").as_str()));
            assert!(seen.focused_in_view(), "plugin-{number:02} is in view");
        }
        for number in (1..37).rev() {
            let seen = window.send(vec![press(egui::Key::ArrowUp)]);
            assert_eq!(seen.focused_label(), Some(format!("plugin-{number:02}").as_str()));
            assert!(seen.focused_in_view(), "plugin-{number:02} is in view");
        }
    }

    #[test]
    fn the_mouse_wheel_scrolls_the_menus_list() {
        let mut window = MenuWindow::new(40, Vec2::new(900.0, 400.0));
        window.open();
        let before = window.send(vec![typed("plugin-")]);
        let first = |seen: &Seen| {
            seen.texts
                .iter()
                .find(|(text, ..)| text == "plugin-01")
                .map(|(_, rect, ..)| rect.top())
        };
        let top = first(&before).expect("the first plugin is in view");
        let over = before.menu.center();
        window.frame(vec![egui::Event::PointerMoved(over)]);
        for _ in 0..6 {
            window.frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -120.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        let after = window.settle();
        assert!(
            first(&after).is_none_or(|now| now < top - 100.0),
            "the wheel scrolled the list: {top} then {:?}",
            first(&after)
        );
    }

    #[test]
    fn no_menu_is_wider_or_taller_than_the_window() {
        for size in [Vec2::new(220.0, 150.0), Vec2::new(300.0, 260.0)] {
            let mut window = MenuWindow::new(40, size);
            window.switches.report(vec![plugin(LONG_PLUGIN, "failed")]);
            let window_rect = Rect::from_min_size(Pos2::ZERO, size);
            let seen = window.open();
            assert!(
                window_rect.contains_rect(seen.menu),
                "{size:?}: the menu {:?} is inside the window",
                seen.menu
            );
            for query in ["a", "plugin", LONG_PLUGIN] {
                let seen = window.search_for(query);
                assert!(
                    window_rect.contains_rect(seen.menu),
                    "{size:?}, searching {query:?}: the menu {:?} is inside the window",
                    seen.menu
                );
            }
        }
    }

    #[test]
    fn the_title_says_whether_input_is_grabbed_while_the_grab_is_on() {
        let output = test_output();
        assert_eq!(
            native_title(&output, Grab::Off),
            "Gnoblin session (HEADLESS-1)",
            "nothing while it is off"
        );
        assert_eq!(
            native_title(&output, Grab::Kept),
            "Gnoblin session (HEADLESS-1) - Input grabbed"
        );
        assert_eq!(
            native_title(&output, Grab::Asked),
            "Gnoblin session (HEADLESS-1) - Input grab refused"
        );
    }

    #[test]
    fn a_click_on_a_chord_in_send_keys_answers_its_keys() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        let chords = chords::menu(&[]);
        // Each text drawn: what it says, where, its rows and whether it was cut.
        type Drawn = Vec<(String, Rect, usize, bool)>;
        let frame = |events: Vec<egui::Event>| -> (Option<Chord>, Drawn) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                events,
                ..egui::RawInput::default()
            };
            let mut clicked = None;
            let mut output = ctx.run_ui(input, |ui| {
                ui.add_space(20.0);
                let button = ui.button(label::MENU_HINT);
                clicked = actions_menu(&button)
                    .open(true)
                    .show(|ui| list_menu(ui, &[], |ui, list| send_keys_menu(ui, list, &chords).cloned()).0)
                    .and_then(|shown| shown.inner);
            });
            let drawn = texts(&output);
            output.textures_delta.clear();
            (clicked, drawn)
        };
        frame(Vec::new());
        let (_, drawn) = frame(Vec::new());
        let super_l = drawn
            .iter()
            .find(|(text, ..)| text == "Super+L")
            .map(|(_, rect, ..)| rect.center())
            .expect("Super+L is in Send keys");
        let button = |pressed| egui::Event::PointerButton {
            pos: super_l,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        frame(vec![egui::Event::PointerMoved(super_l), button(true)]);
        let (clicked, _) = frame(vec![button(false)]);
        let clicked = clicked.expect("the click picks a chord");
        assert_eq!(clicked.name, "Super+L");
        assert_eq!(clicked.keys, [125, 38], "Super, then L");
    }

    #[test]
    fn the_menu_button_stays_pressed_while_its_menu_is_open() {
        assert_eq!(bar_fill(false, true, false), Some(colour::PRESSED), "open, not hovered");
        assert_eq!(bar_fill(false, true, true), Some(colour::PRESSED), "open and hovered");
        assert_eq!(bar_fill(true, false, true), Some(colour::PRESSED), "held down");
        assert_eq!(bar_fill(false, false, true), Some(colour::HOVER));
        assert_eq!(bar_fill(false, false, false), None);

        // A title bar whose menu button is clicked: its slot is filled pressed while the menu is open, and not after a
        // click outside closes it.
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        let bar = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, TITLE_BAR));
        let slot = bar_slot(bar, 3);
        let frame = |events: Vec<egui::Event>| -> bool {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                events,
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let menu = egui::Panel::top("title-bar")
                    .exact_size(TITLE_BAR)
                    .frame(egui::Frame::NONE)
                    .show_separator_line(false)
                    .resizable(false)
                    .show(ui, |ui| title_bar(ui, "Gnoblin session (NESTED-1)", None, None, true))
                    .inner;
                if let Some(button) = menu {
                    actions_menu(&button).show(|ui| style::row(ui, Row::new(label::SCREENSHOT)));
                }
            });
            output.textures_delta.clear();
            let mut pressed = false;
            for clipped in &output.shapes {
                if let egui::Shape::Rect(rect) = &clipped.shape {
                    pressed |= slot.contains(rect.rect.center()) && rect.fill == colour::PRESSED;
                }
            }
            pressed
        };
        let click = |at: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            frame(vec![egui::Event::PointerMoved(at), button(true)]);
            frame(vec![button(false)]);
        };
        assert!(!frame(Vec::new()), "closed: no fill");
        click(slot.center());
        // Moved away, the button is not hovered: the fill is the open menu's.
        frame(vec![egui::Event::PointerMoved(Pos2::new(100.0, 400.0))]);
        let open = egui::Popup::is_any_open(&ctx);
        let shapes = frame(Vec::new());
        assert!(shapes, "pressed while the menu is open (a popup open: {open})");
        click(Pos2::new(100.0, 400.0));
        assert!(!frame(Vec::new()), "back once it closed");
    }

    #[test]
    fn the_run_dialog_runs_on_enter_and_closes_on_escape() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        style::apply(&ctx);
        let mut command = String::new();
        let mut frame = |events: Vec<egui::Event>, focus: bool| -> RunOutcome {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
                events,
                ..egui::RawInput::default()
            };
            let mut outcome = RunOutcome::Open;
            let mut output = ctx.run_ui(input, |ui| {
                outcome = run_dialog(ui.ctx(), &mut command, None, focus);
            });
            output.textures_delta.clear();
            outcome
        };
        let key = |key: egui::Key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(frame(Vec::new(), true), RunOutcome::Open);
        assert_eq!(
            frame(vec![egui::Event::Text("foot".to_owned())], false),
            RunOutcome::Open
        );
        assert_eq!(frame(vec![key(egui::Key::Enter)], false), RunOutcome::Run);
        assert_eq!(frame(vec![key(egui::Key::Escape)], false), RunOutcome::Close);
        assert_eq!(command, "foot", "the field took the keyboard as the dialog opened");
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
    fn frame_stats_count_frames_per_period_and_log_now_and_then() {
        let start = Instant::now();
        let mut stats = FrameStats::new(start);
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
