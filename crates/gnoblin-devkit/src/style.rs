//! The devkit's look, set once on egui's style so every menu, submenu, tooltip, the log and the stats panel share it:
//! the plain dark frame of the old nested session window. Square corners everywhere, no drop shadows (a 1-point border
//! instead), the title bar's colours ([`colour`]), a faint white over the whole row under the pointer, thin
//! separators, and the menu's rows drawn here rather than with egui's buttons, checkboxes and radio buttons:
//!
//! - [`row`]: one action, [`ROW_HEIGHT`] high, its hover and keyboard focus filling the row from the menu's left edge to
//!   its right; a mark column ([`Mark`]: a thin-line check box or a square radio dot, or nothing), the label, a
//!   right-aligned state column and a submenu chevron. Labels never wrap; one too long for its menu is cut with an
//!   ellipsis and shown whole under the pointer.
//! - [`header`], [`separator`] and [`status_line`]: a section's title, a 1-point rule across the menu, and a line of
//!   state (cut, and whole under the pointer).
//! - [`menu_width`]: a menu's width from its rows' measured text, so nothing in it is cut unless it is longer than
//!   [`MAX_MENU_WIDTH`].

use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Rect, Sense, Shadow, Stroke, Vec2};

/// The frame's colours, measured from the old nested session window.
pub mod colour {
    use eframe::egui::Color32;

    /// The title bar, the border round the stream, and the menus' and panels' background.
    pub const FRAME: Color32 = Color32::from_rgb(0x2d, 0x2d, 0x30);
    /// The title, the buttons' glyphs and every label.
    pub const TEXT: Color32 = Color32::from_rgb(0xee, 0xee, 0xee);
    /// The title and the glyphs of a window without the keyboard focus, and secondary text (states, headers, status).
    pub const TEXT_BACKDROP: Color32 = Color32::from_rgb(0x8e, 0x8e, 0x91);
    /// A button or a row under the pointer: white at 7 %.
    pub const HOVER: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);
    /// A button or a row held down: white at 14 %.
    pub const PRESSED: Color32 = Color32::from_rgba_premultiplied(36, 36, 36, 36);
    /// The 1-point border of menus, tooltips and panels, and the separators: white at 12 % over [`FRAME`].
    pub const LINE: Color32 = Color32::from_rgb(0x48, 0x48, 0x4b);
    /// The background of a text field and the graph: darker than [`FRAME`].
    pub const FIELD: Color32 = Color32::from_rgb(0x1f, 0x1f, 0x22);
    /// Selected text in a field.
    pub const SELECTION: Color32 = Color32::from_rgb(0x4a, 0x4a, 0x52);
    /// A warning (a cast that failed, a plugin in an odd state).
    pub const WARN: Color32 = Color32::from_rgb(0xe5, 0xa5, 0x0a);
    /// An error (the session gone, a switch that failed).
    pub const ERROR: Color32 = Color32::from_rgb(0xed, 0x5e, 0x5e);
}

/// The height of a menu row, in points.
pub const ROW_HEIGHT: f32 = 24.0;

/// The height of a section header and a status line, in points.
pub const LINE_HEIGHT: f32 = 20.0;

/// The size of a row's text, in points.
pub const TEXT_SIZE: f32 = 13.0;

/// The size of a section header's text, in points.
pub const HEADER_SIZE: f32 = 11.0;

/// The menus' margin inside their border: rows fill it sideways (their highlight reaches the border), tooltips keep
/// their text off the border with it.
pub const MENU_MARGIN: Margin = Margin {
    left: 4,
    right: 4,
    top: 4,
    bottom: 4,
};

/// From a row's left edge to its mark column, in points.
const LEAD: f32 = 6.0;

/// The mark column's width, in points; a row's label starts after it, marked or not, so every label lines up.
const MARK: f32 = 20.0;

/// The least room between a label and the state column, in points.
const GAP: f32 = 24.0;

/// The submenu chevron's column, in points.
const ARROW: f32 = 16.0;

/// From the end of a row's last column to its right edge, in points.
const TRAIL: f32 = 10.0;

/// The side of a mark's box, in points.
const MARK_BOX: f32 = 10.0;

/// The narrowest a menu is, in points.
pub const MIN_MENU_WIDTH: f32 = 160.0;

/// The widest a menu is, in points: a longer label (a plugin's name, a status line) is cut, and whole under the pointer.
pub const MAX_MENU_WIDTH: f32 = 520.0;

/// The room a menu keeps between its frame and the window's edge, in points.
pub const WINDOW_EDGE: f32 = 4.0;

/// The narrowest a menu is made to fit a window narrower than [`MIN_MENU_WIDTH`] needs, in points.
const NARROWEST_MENU: f32 = 96.0;

/// The height of a [`separator`], in points.
pub const SEPARATOR_HEIGHT: f32 = 9.0;

/// The devkit's style on every theme of `ctx`.
pub fn apply(ctx: &egui::Context) {
    ctx.all_styles_mut(devkit_style);
}

/// The devkit's style: the title bar's colours, square corners, no shadows, 1-point borders and rules.
pub fn devkit_style(style: &mut egui::Style) {
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(colour::TEXT_BACKDROP);
    visuals.panel_fill = colour::FRAME;
    visuals.window_fill = colour::FRAME;
    visuals.faint_bg_color = colour::FRAME;
    visuals.extreme_bg_color = colour::FIELD;
    visuals.text_edit_bg_color = Some(colour::FIELD);
    visuals.code_bg_color = colour::FIELD;
    visuals.window_stroke = Stroke::new(1.0, colour::LINE);
    visuals.window_corner_radius = CornerRadius::ZERO;
    visuals.menu_corner_radius = CornerRadius::ZERO;
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow::NONE;
    visuals.window_highlight_topmost = false;
    visuals.warn_fg_color = colour::WARN;
    visuals.error_fg_color = colour::ERROR;
    visuals.selection.bg_fill = colour::SELECTION;
    visuals.selection.stroke = Stroke::new(1.0, colour::TEXT_BACKDROP);
    visuals.button_frame = false;
    visuals.collapsing_header_frame = false;
    visuals.indent_has_left_vline = false;
    visuals.resize_corner_size = 10.0;
    let widgets = &mut visuals.widgets;
    for (state, fill) in [
        (&mut widgets.noninteractive, Color32::TRANSPARENT),
        (&mut widgets.inactive, Color32::TRANSPARENT),
        (&mut widgets.hovered, colour::HOVER),
        (&mut widgets.active, colour::PRESSED),
        (&mut widgets.open, colour::HOVER),
    ] {
        state.corner_radius = CornerRadius::ZERO;
        state.expansion = 0.0;
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.fg_stroke = Stroke::new(1.0, colour::TEXT);
        state.bg_stroke = Stroke::NONE;
    }
    // Separators and the panel's frame lines use the noninteractive stroke; a text field's resting border the inactive.
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, colour::LINE);
    widgets.inactive.bg_stroke = Stroke::new(1.0, colour::LINE);
    widgets.hovered.bg_stroke = Stroke::new(1.0, colour::TEXT_BACKDROP);
    style.visuals = visuals;

    let spacing = &mut style.spacing;
    spacing.menu_margin = MENU_MARGIN;
    spacing.window_margin = Margin::same(8);
    spacing.item_spacing = Vec2::new(8.0, 0.0);
    spacing.button_padding = Vec2::new(8.0, 3.0);
    spacing.interact_size.y = ROW_HEIGHT;
    spacing.menu_spacing = 0.0;
    // A scrolling menu's bar floats over the right end of the rows (the rows keep `TRAIL` empty there): thin, in the
    // text's colour, faint while nothing moves it, so a menu taller than the window shows that it scrolls.
    spacing.scroll = egui::style::ScrollStyle {
        foreground_color: true,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.3,
        dormant_handle_opacity: 0.3,
        active_handle_opacity: 0.6,
        interact_handle_opacity: 0.9,
        ..egui::style::ScrollStyle::thin()
    };
    for (text_style, size) in [
        (egui::TextStyle::Body, TEXT_SIZE),
        (egui::TextStyle::Button, TEXT_SIZE),
        (egui::TextStyle::Small, HEADER_SIZE),
    ] {
        if let Some(font) = style.text_styles.get_mut(&text_style) {
            font.size = size;
        }
    }
}

/// A row's mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// No mark (the column stays, so the label lines up with marked rows').
    None,
    /// A check box: a thin square, with a check when on.
    Check(bool),
    /// One choice of several: a square dot when chosen, nothing otherwise.
    Radio(bool),
}

/// One menu row.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    pub text: &'a str,
    pub mark: Mark,
    /// The right-aligned state, and its colour.
    pub state: Option<(&'a str, Color32)>,
    /// Whether it opens a submenu.
    pub submenu: bool,
    pub enabled: bool,
}

impl<'a> Row<'a> {
    /// An action row with nothing but its label.
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            mark: Mark::None,
            state: None,
            submenu: false,
            enabled: true,
        }
    }

    #[must_use]
    pub fn mark(self, mark: Mark) -> Self {
        Self { mark, ..self }
    }

    #[must_use]
    pub fn state(self, text: &'a str, colour: Color32) -> Self {
        Self {
            state: Some((text, colour)),
            ..self
        }
    }

    #[must_use]
    pub fn submenu(self) -> Self {
        Self { submenu: true, ..self }
    }

    #[must_use]
    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    /// The width the row needs for its label, its state and its chevron on one line, measured with `painter`'s fonts.
    #[must_use]
    pub fn width(&self, painter: &egui::Painter) -> f32 {
        let text = text_width(painter, self.text, TEXT_SIZE);
        let state = self
            .state
            .map_or(0.0, |(state, _)| GAP + text_width(painter, state, TEXT_SIZE));
        let arrow = if self.submenu { ARROW } else { 0.0 };
        LEAD + MARK + text + state.max(if self.submenu { GAP / 2.0 } else { 0.0 }) + arrow + TRAIL
    }
}

/// The width of `text` on one line at `size`, in points.
#[must_use]
pub fn text_width(painter: &egui::Painter, text: &str, size: f32) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), egui::FontId::proportional(size), colour::TEXT)
        .size()
        .x
}

/// A menu's width for rows that need `widths` (from [`Row::width`], [`header_width`] and the like): the widest, within
/// [`MIN_MENU_WIDTH`] and [`MAX_MENU_WIDTH`], in whole points.
#[must_use]
pub fn menu_width(widths: impl IntoIterator<Item = f32>) -> f32 {
    widths
        .into_iter()
        .fold(MIN_MENU_WIDTH, f32::max)
        .min(MAX_MENU_WIDTH)
        .ceil()
}

/// Sets `ui`'s width to [`menu_width`] of `widths`, or less when the window is narrower than that menu: a menu is never
/// wider than the window it opens in (its frame and a few points at the edges included), and a row that no longer fits
/// is cut like a long label.
pub fn set_menu_width(ui: &mut egui::Ui, widths: impl IntoIterator<Item = f32>) {
    let margin = ui.spacing().menu_margin;
    let frame = f32::from(margin.left) + f32::from(margin.right) + 2.0;
    let room = ui.ctx().content_rect().width() - frame - 2.0 * WINDOW_EDGE;
    ui.set_width(menu_width(widths).min(room.max(NARROWEST_MENU)).floor());
}

/// The width a section header needs.
#[must_use]
pub fn header_width(painter: &egui::Painter, text: &str) -> f32 {
    LEAD + MARK + text_width(painter, text, HEADER_SIZE) + TRAIL
}

/// `rect` widened to the menu's border: a row's highlight and a separator reach the frame's edges.
fn edge_to_edge(ui: &egui::Ui, rect: Rect) -> Rect {
    let margin = ui.spacing().menu_margin;
    Rect::from_min_max(
        Pos2::new(rect.min.x - f32::from(margin.left), rect.min.y),
        Pos2::new(rect.max.x + f32::from(margin.right), rect.max.y),
    )
}

/// One line of `text` at `size` no wider than `width`, cut with an ellipsis when it is longer.
fn one_line(
    painter: &egui::Painter,
    text: &str,
    size: f32,
    colour: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), egui::FontId::proportional(size), colour);
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

/// A menu row ([`Row`]) across the menu's width. Clicking it, or Enter or Space while it has the keyboard focus (the
/// menu's arrow keys move that), answers `clicked()`; a label or state cut to fit shows whole under the pointer.
pub fn row(ui: &mut egui::Ui, row: Row<'_>) -> egui::Response {
    let sense = if row.enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), sense);
    let role = match row.mark {
        Mark::None => egui::Role::MenuItem,
        Mark::Check(_) => egui::Role::MenuItemCheckBox,
        Mark::Radio(_) => egui::Role::MenuItemRadio,
    };
    response.widget_info(|| match row.mark {
        Mark::None => egui::WidgetInfo::labeled(role, row.enabled, row.text),
        Mark::Check(on) | Mark::Radio(on) => egui::WidgetInfo::selected(role, row.enabled, on, row.text),
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    if row.enabled {
        if response.is_pointer_button_down_on() {
            painter.rect_filled(edge_to_edge(ui, rect), 0.0, colour::PRESSED);
        } else if response.hovered() || response.has_focus() {
            painter.rect_filled(edge_to_edge(ui, rect), 0.0, colour::HOVER);
        }
    }
    let fg = if row.enabled {
        colour::TEXT
    } else {
        colour::TEXT_BACKDROP.gamma_multiply(0.7)
    };
    let centre_y = rect.center().y;
    paint_mark(
        painter,
        Pos2::new(rect.min.x + LEAD + MARK_BOX / 2.0, centre_y),
        row.mark,
        fg,
    );
    let mut right = rect.max.x - TRAIL;
    if row.submenu {
        paint_chevron(painter, Pos2::new(right - ARROW / 2.0 + 2.0, centre_y), fg);
        right -= ARROW;
    }
    let text_left = rect.min.x + LEAD + MARK;
    let mut cut = false;
    let mut label_right = right;
    if let Some((state, state_colour)) = row.state {
        let state_colour = if row.enabled { state_colour } else { fg };
        // The state has the room the label leaves (the label keeps at least half the row when both do not fit).
        let label = text_width(painter, row.text, TEXT_SIZE).min((right - text_left) / 2.0);
        let room = (right - text_left - label - GAP).max(0.0);
        let galley = one_line(painter, state, TEXT_SIZE, state_colour, room);
        cut |= galley.elided;
        let at = Pos2::new(right - galley.size().x, centre_y - galley.size().y / 2.0).round();
        label_right = at.x - GAP;
        painter.galley(at, galley, state_colour);
    }
    let galley = one_line(painter, row.text, TEXT_SIZE, fg, label_right - text_left);
    cut |= galley.elided;
    painter.galley(
        Pos2::new(text_left, centre_y - galley.size().y / 2.0).round(),
        galley,
        fg,
    );
    if cut {
        let whole = match row.state {
            Some((state, _)) => format!("{} - {state}", row.text),
            None => row.text.to_owned(),
        };
        return response.on_hover_text(whole);
    }
    response
}

/// A section's title: small secondary text in the label column.
pub fn header(ui: &mut egui::Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE_HEIGHT), Sense::hover());
    let painter = ui.painter();
    let galley = one_line(
        painter,
        text,
        HEADER_SIZE,
        colour::TEXT_BACKDROP,
        rect.width() - LEAD - MARK - TRAIL,
    );
    let at = Pos2::new(rect.min.x + LEAD + MARK, rect.max.y - galley.size().y - 2.0).round();
    painter.galley(at, galley, colour::TEXT_BACKDROP);
}

/// A 1-point rule across the menu, from border to border, with room above and below.
pub fn separator(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), SEPARATOR_HEIGHT), Sense::hover());
    let line = edge_to_edge(ui, rect);
    let y = rect.center().y.round() + 0.5;
    ui.painter()
        .hline(line.min.x..=line.max.x, y, Stroke::new(1.0, colour::LINE));
}

/// A line of state in `colour`, in the label column, cut with an ellipsis to the menu's width and whole under the
/// pointer.
pub fn status_line(ui: &mut egui::Ui, text: &str, colour: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE_HEIGHT), Sense::hover());
    let painter = ui.painter();
    let galley = one_line(painter, text, TEXT_SIZE, colour, rect.width() - LEAD - MARK - TRAIL);
    let cut = galley.elided;
    let at = Pos2::new(rect.min.x + LEAD + MARK, rect.center().y - galley.size().y / 2.0).round();
    painter.galley(at, galley, colour);
    if cut {
        return response.on_hover_text(text);
    }
    response
}

/// The size of the monospace lines (an output's two lines), in points.
const MONO_SIZE: f32 = 12.0;

/// The width a [`mono_line`] needs for `text`.
#[must_use]
pub fn mono_width(painter: &egui::Painter, text: &str) -> f32 {
    let galley = painter.layout_no_wrap(text.to_owned(), egui::FontId::monospace(MONO_SIZE), colour::TEXT);
    LEAD + galley.size().x + TRAIL
}

/// A line of `text` in the monospace font from the row's lead, whole (the menu is as wide as it): the lines whose
/// columns line up under each other, an output's two lines.
pub fn mono_line(ui: &mut egui::Ui, text: &str, colour: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE_HEIGHT), Sense::hover());
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(text.to_owned(), egui::FontId::monospace(MONO_SIZE), colour);
    let at = Pos2::new(rect.min.x + LEAD, rect.center().y - galley.size().y / 2.0).round();
    painter.galley(at, galley, colour);
}

/// A plain text button: a 1-point border, the hover and press fills, no rounding.
pub fn flat_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let width = text_width(ui.painter(), text, TEXT_SIZE) + 20.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width.ceil(), ROW_HEIGHT - 2.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    let painter = ui.painter();
    if response.is_pointer_button_down_on() {
        painter.rect_filled(rect, 0.0, colour::PRESSED);
    } else if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 0.0, colour::HOVER);
    }
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, colour::LINE), egui::StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(TEXT_SIZE),
        colour::TEXT,
    );
    response
}

/// The width [`flat_button`] takes for `text`.
#[must_use]
pub fn flat_button_width(painter: &egui::Painter, text: &str) -> f32 {
    (text_width(painter, text, TEXT_SIZE) + 20.0).ceil()
}

/// Draws a row's mark round `centre`: a check box [`MARK_BOX`] points square in a 1-point line, with a check in a
/// 1.5-point line when on; a radio choice as a square dot.
fn paint_mark(painter: &egui::Painter, centre: Pos2, mark: Mark, colour: Color32) {
    let at = |x: f32, y: f32| centre + Vec2::new(x, y);
    match mark {
        Mark::None | Mark::Radio(false) => {}
        Mark::Check(on) => {
            let square = Rect::from_center_size(centre, Vec2::splat(MARK_BOX));
            let line = if on { colour } else { colour.gamma_multiply(0.6) };
            painter.rect_stroke(square, 0.0, Stroke::new(1.0, line), egui::StrokeKind::Inside);
            if on {
                painter.line(
                    vec![at(-2.8, 0.2), at(-0.8, 2.2), at(3.0, -2.2)],
                    Stroke::new(1.5, colour),
                );
            }
        }
        Mark::Radio(true) => {
            painter.rect_filled(Rect::from_center_size(centre, Vec2::splat(6.0)), 0.0, colour);
        }
    }
}

/// Draws a submenu's chevron round `centre`: a thin `›`, as wide as a line of the window buttons' glyphs is high.
fn paint_chevron(painter: &egui::Painter, centre: Pos2, colour: Color32) {
    let at = |x: f32, y: f32| centre + Vec2::new(x, y);
    painter.line(
        vec![at(-2.0, -4.0), at(2.0, 0.0), at(-2.0, 4.0)],
        Stroke::new(1.5, colour),
    );
}

/// Draws a thin `×` [`MARK_BOX`] points square round `centre` (the stats panel's close button).
pub fn paint_close(painter: &egui::Painter, centre: Pos2, colour: Color32) {
    let reach = MARK_BOX / 2.0 - 1.0;
    let at = |x: f32, y: f32| centre + Vec2::new(x, y);
    let stroke = Stroke::new(1.5, colour);
    painter.line_segment([at(-reach, -reach), at(reach, reach)], stroke);
    painter.line_segment([at(reach, -reach), at(-reach, reach)], stroke);
}
