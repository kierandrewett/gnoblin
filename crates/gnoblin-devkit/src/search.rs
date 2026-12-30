//! The actions menu's lists and its search.
//!
//! A menu is built from a [`List`]: every row goes through it, so one pass over the menu's code can
//!
//! - measure the rows ([`List::measure`]), which sizes the menu to its widest row without drawing anything,
//! - draw them all, in submenus as they are ([`List::all`]),
//! - or draw only those whose label has every word of the search ([`List::matching`]), flat: the rows of every submenu
//!   one after the other, each section under its header, the sections with no match left out.
//!
//! [`List::scroll`] puts the rows in a scroll area no taller than the window, and moves through them for the keys the
//! mouse wheel has no key for: Page Up, Page Down, Home and End (the arrow keys are egui's, which moves the keyboard
//! focus from row to row; a row that gets the focus scrolls into view).
//!
//! [`MenuSearch`] is the field at the top of the main menu and what is typed in it. It has the keyboard when the menu
//! opens. Text typed while a row has it goes to the field, and the keys the field owns (Enter, Escape, paging) are taken
//! from the frame's input, so the session never sees them: the picture has the keyboard only while it has egui's focus,
//! and the menu's field has it.

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    self, Color32, Context, Event, EventFilter, Id, Key, Modifiers, Pos2, Rect, Response, Sense, Ui, Vec2,
};

use crate::style::{self, Row, colour};

/// The room kept between a menu and the window's edge, in points.
const EDGE: f32 = style::WINDOW_EDGE;

/// The least height of a scrolling list, in points: three rows.
const MIN_LIST: f32 = style::ROW_HEIGHT * 3.0;

/// The id of the search field. One menu is open at a time.
fn field_id() -> Id {
    Id::unique("gnoblin-devkit-menu-search")
}

/// The paging keys of a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Jump {
    pub page_up: bool,
    pub page_down: bool,
    pub home: bool,
    pub end: bool,
}

impl Jump {
    /// Takes the paging keys from `input`: whoever takes them owns them.
    fn take_from(input: &mut egui::InputState) -> Self {
        Self {
            page_up: input.consume_key(Modifiers::NONE, Key::PageUp),
            page_down: input.consume_key(Modifiers::NONE, Key::PageDown),
            home: input.consume_key(Modifiers::NONE, Key::Home),
            end: input.consume_key(Modifiers::NONE, Key::End),
        }
    }

    fn any(self) -> bool {
        self.page_up || self.page_down || self.home || self.end
    }

    fn or(self, other: Self) -> Self {
        Self {
            page_up: self.page_up || other.page_up,
            page_down: self.page_down || other.page_down,
            home: self.home || other.home,
            end: self.end || other.end,
        }
    }
}

/// What the keyboard asked of the main menu in a frame, taken from the input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    /// Enter in the field while it holds a search: pick the first match.
    pub enter: bool,
    /// The paging keys pressed while the field has the keyboard.
    pub jump: Jump,
}

/// The search of the main menu: the text, and whether the field is to take the keyboard.
#[derive(Debug, Default)]
pub struct MenuSearch {
    query: String,
    /// The field takes the keyboard (and its caret goes to the end of the text) in the next frame it is drawn: the menu
    /// just opened, text was typed while a row had the keyboard, or Escape cleared the search.
    focus: bool,
    /// The menu just opened, so its list starts at its top.
    fresh: bool,
}

impl MenuSearch {
    /// The menu opened: nothing searched for, and the field takes the keyboard.
    pub fn open(&mut self) {
        self.query.clear();
        self.focus = true;
        self.fresh = true;
    }

    /// Whether a search narrows the menu: a field holding only spaces does not.
    #[must_use]
    pub fn is_searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Whether the menu just opened since the last call, which asks the list to start at its top.
    pub fn take_fresh(&mut self) -> bool {
        std::mem::take(&mut self.fresh)
    }

    /// Takes what the keyboard did that belongs to the search, from this frame's input.
    ///
    /// - Printable text, and Backspace, typed while a row (not the field) has the keyboard: they go to the field, which
    ///   takes the keyboard. Spaces do not: Space picks the row that has it.
    /// - Escape clears a search and keeps the menu open; with nothing searched it is left for egui to close the menu.
    /// - Enter and the paging keys while the field has the keyboard.
    pub fn keys(&mut self, ctx: &Context) -> Keys {
        let in_field = ctx.memory(|memory| memory.has_focus(field_id()));
        let mut keys = Keys::default();
        ctx.input_mut(|input| {
            if !in_field {
                let mut typed = String::new();
                input.events.retain(|event| match event {
                    Event::Text(text) if !text.trim().is_empty() => {
                        typed.push_str(text);
                        false
                    }
                    _ => true,
                });
                if !typed.is_empty() {
                    self.query.push_str(&typed);
                    self.focus = true;
                }
                if !self.query.is_empty() && input.consume_key(Modifiers::NONE, Key::Backspace) {
                    self.query.pop();
                    self.focus = true;
                }
            }
            if !self.query.is_empty() && input.consume_key(Modifiers::NONE, Key::Escape) {
                self.query.clear();
                self.focus = true;
            }
            if in_field {
                // Enter would end the field's editing and drop its keyboard focus.
                keys.enter = input.consume_key(Modifiers::NONE, Key::Enter) && self.is_searching();
                keys.jump = Jump::take_from(input);
            }
        });
        keys
    }

    /// The field: `hint` in it while it is empty, a thin cross at its right end while it is not.
    pub fn field(&mut self, ui: &mut Ui, hint: &str) {
        let id = field_id();
        if self.focus {
            // Typed or cleared from outside: the caret goes after the text.
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(self.query.chars().count()))));
                egui::TextEdit::store_state(ui.ctx(), id, state);
            }
        }
        let cross = style::ROW_HEIGHT;
        let response = egui::TextEdit::singleline(&mut self.query)
            .id(id)
            .hint_text(hint)
            .margin(egui::Margin {
                left: 6,
                right: cross as i8,
                top: 4,
                bottom: 4,
            })
            .desired_width(ui.available_width())
            // Left and right move the caret; up and down leave the field for the rows (egui's own keyboard walk).
            .event_filter(EventFilter {
                horizontal_arrows: true,
                vertical_arrows: false,
                tab: false,
                escape: true,
            })
            .show(ui)
            .response
            .response;
        if response.changed() {
            // The rows the text leaves in are decided before the field is drawn, so draw this frame again.
            ui.ctx().request_discard("the search text changed");
        }
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        if !self.query.is_empty() {
            let rect = Rect::from_min_size(
                Pos2::new(response.rect.right() - cross, response.rect.top()),
                Vec2::new(cross, response.rect.height()),
            );
            let clear = ui.interact(rect, id.with("clear"), Sense::CLICK);
            let tint = if clear.hovered() {
                colour::TEXT
            } else {
                colour::TEXT_BACKDROP
            };
            style::paint_close(ui.painter(), rect.center(), tint);
            if clear.clicked() {
                self.query.clear();
                ui.ctx().request_discard("the search was cleared");
                self.focus = true;
            }
        }
    }
}

/// Whether `label` has every word of the search `terms` (lower case), whatever the case of either.
fn matches(terms: &[String], label: &str) -> bool {
    let label = label.to_lowercase();
    terms.iter().all(|term| label.contains(term.as_str()))
}

/// What one pass over a menu's rows does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Finds the width the rows need and the height of the ones the search keeps; draws nothing and answers no row.
    Measure,
    Draw,
}

/// A row that was drawn, and whether it was picked: clicked, or taken by Enter in the search field.
pub struct Hit {
    pub response: Response,
    pub picked: bool,
}

impl Hit {
    /// The row with `text` shown under the pointer.
    #[must_use]
    pub fn hover(self, text: &str) -> Self {
        Self {
            response: self.response.on_hover_text(text),
            picked: self.picked,
        }
    }
}

/// The rows of a menu, shown, filtered or only measured.
pub struct List {
    stage: Stage,
    /// The lower-case words a row's label must all have; none shows every row, in submenus. With some, the rows of
    /// every submenu come one after the other under headers of their own: a search.
    terms: Vec<String>,
    /// Enter in the field is not used yet: the first enabled row shown takes it.
    enter: bool,
    drawn: usize,
    /// The header of a flat section, drawn with its first row.
    pending: Option<String>,
    widest: f32,
    height: f32,
    /// The rows that can take the keyboard, in order, and where they were drawn.
    rows: Vec<(Id, Rect)>,
}

impl List {
    fn new(stage: Stage, query: &str, enter: bool) -> Self {
        Self {
            stage,
            terms: query.split_whitespace().map(str::to_lowercase).collect(),
            enter,
            drawn: 0,
            pending: None,
            widest: 0.0,
            height: 0.0,
            rows: Vec::new(),
        }
    }

    /// A pass that only measures the menu a search of `query` leaves (all of it for an empty one).
    #[must_use]
    pub fn measure(query: &str) -> Self {
        Self::new(Stage::Measure, query, false)
    }

    /// Every row, in submenus.
    #[must_use]
    pub fn all() -> Self {
        Self::new(Stage::Draw, "", false)
    }

    /// The rows whose label has every word of `query`, flat. `enter`: Enter was pressed in the field.
    #[must_use]
    pub fn matching(query: &str, enter: bool) -> Self {
        Self::new(Stage::Draw, query, enter)
    }

    #[must_use]
    pub fn is_flat(&self) -> bool {
        !self.terms.is_empty()
    }

    /// How many rows were drawn (or, measuring, would be).
    #[must_use]
    pub fn drawn(&self) -> usize {
        self.drawn
    }

    /// The width the measured rows need, for [`style::set_menu_width`]: the widest row there is, whatever the search.
    #[must_use]
    pub fn widest(&self) -> f32 {
        self.widest
    }

    /// The height of the measured rows the search keeps, headers and rules with them.
    #[must_use]
    pub fn height(&self) -> f32 {
        self.height
    }

    fn measuring(&self) -> bool {
        self.stage == Stage::Measure
    }

    /// A section's header: drawn at once in a submenu, and with the section's first match in a search, which names the
    /// submenu too (`flat`).
    pub fn section(&mut self, ui: &mut Ui, local: Option<&str>, flat: &str) {
        let text = if self.is_flat() { Some(flat) } else { local };
        let Some(text) = text else {
            return;
        };
        if self.measuring() {
            self.widest = self.widest.max(style::header_width(ui.painter(), text));
        }
        if self.is_flat() {
            self.pending = Some(text.to_owned());
        } else if self.measuring() {
            self.height += style::LINE_HEIGHT;
        } else {
            style::header(ui, text);
        }
    }

    /// A rule between a submenu's sections: a search has the headers' instead.
    pub fn rule(&mut self, ui: &mut Ui) {
        if self.is_flat() {
            return;
        }
        if self.measuring() {
            self.height += style::SEPARATOR_HEIGHT;
        } else {
            style::separator(ui);
        }
    }

    /// A line of monospace text, as the *Outputs* menu starts with: not in a search.
    pub fn mono(&mut self, ui: &mut Ui, text: &str, colour: Color32) {
        if self.is_flat() {
            return;
        }
        if self.measuring() {
            self.widest = self.widest.max(style::mono_width(ui.painter(), text));
            self.height += style::LINE_HEIGHT;
        } else {
            style::mono_line(ui, text, colour);
        }
    }

    /// A line of state, as an empty menu says so: not in a search.
    pub fn status(&mut self, ui: &mut Ui, text: &str, colour: Color32) {
        if self.is_flat() {
            return;
        }
        if self.measuring() {
            self.widest = self.widest.max(style::header_width(ui.painter(), text));
            self.height += style::LINE_HEIGHT;
        } else {
            style::status_line(ui, text, colour);
        }
    }

    /// Makes the menu at least as wide as `row` needs, though `row` is not drawn here (a row that shows the widest
    /// state its menu can have).
    pub fn reserve(&mut self, ui: &Ui, row: Row<'_>) {
        if self.measuring() {
            self.widest = self.widest.max(row.width(ui.painter()));
        }
    }

    /// The header the last [`Self::section`] left for the first row that is shown.
    fn heading(&mut self, ui: &mut Ui) {
        let Some(text) = self.pending.take() else {
            return;
        };
        if self.measuring() {
            if self.drawn > 0 {
                self.height += style::SEPARATOR_HEIGHT;
            }
            self.height += style::LINE_HEIGHT;
            return;
        }
        if self.drawn > 0 {
            style::separator(ui);
        }
        style::header(ui, &text);
    }

    /// One row. Answers nothing while measuring and for a row the search leaves out.
    pub fn row(&mut self, ui: &mut Ui, row: Row<'_>) -> Option<Hit> {
        if self.measuring() {
            self.widest = self.widest.max(row.width(ui.painter()));
        }
        if !matches(&self.terms, row.text) {
            return None;
        }
        self.heading(ui);
        if self.measuring() {
            self.height += style::ROW_HEIGHT;
            self.drawn += 1;
            return None;
        }
        let enabled = row.enabled;
        let response = style::row(ui, row);
        // The arrow keys moved the keyboard to a row that is not in view.
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let mut picked = response.clicked();
        if enabled {
            self.rows.push((response.id, response.rect));
            if std::mem::take(&mut self.enter) {
                picked = true;
            }
        }
        self.drawn += 1;
        Some(Hit { response, picked })
    }

    /// The rows in a scroll area from here down, as tall as they are (`height`, from measuring them) but no taller than
    /// the window: `reserve` is the height of what the menu draws after the list (the rows that stay in view), `top`
    /// scrolls the list to its start (so does a change of the search's words), and `field` are the paging keys the
    /// search field took. The mouse wheel, the scroll bar and, for the paging keys, the keyboard move through the list.
    pub fn scroll<R>(
        &mut self,
        ui: &mut Ui,
        height: f32,
        reserve: f32,
        top: bool,
        field: Jump,
        content: impl FnOnce(&mut Ui, &mut Self) -> R,
    ) -> R {
        let words = ui.scope_id().with("menu-list-words");
        let narrowed = ui.data_mut(|data| {
            let before = data.get_temp::<Vec<String>>(words);
            data.insert_temp(words, self.terms.clone());
            before.is_some_and(|before| before != self.terms)
        });
        // The area is exactly as tall as its rows, in a space of that size. A menu's own space is only as large as the
        // menu was in the last frame (the first frame, a default one), so a search that adds rows would not show them
        // until a frame later, if the area took its room from the menu.
        let size = Vec2::new(ui.available_width(), room(ui, reserve).min(height.ceil()));
        ui.allocate_ui(size, |ui| {
            let mut area = egui::ScrollArea::vertical()
                .id_salt("menu-list")
                .auto_shrink([false, false]);
            if top || narrowed {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show(ui, |ui| {
                let result = content(ui, self);
                self.page(ui, field);
                result
            })
            .inner
        })
        .inner
    }

    /// Moves the keyboard by a page, or to the first or last row, for the paging keys.
    fn page(&self, ui: &mut Ui, field: Jump) {
        let focused = ui.ctx().memory(|memory| memory.focused());
        let at = focused.and_then(|focused| self.rows.iter().position(|(id, _)| *id == focused));
        let mut keys = field;
        if at.is_some() {
            keys = keys.or(ui.ctx().input_mut(Jump::take_from));
        }
        if !keys.any() || self.rows.is_empty() {
            return;
        }
        let last = self.rows.len() - 1;
        let page = ((ui.clip_rect().height() / style::ROW_HEIGHT) as usize)
            .saturating_sub(1)
            .max(1);
        let target = if keys.home {
            0
        } else if keys.end {
            last
        } else if keys.page_down {
            at.map_or(page - 1, |at| at + page).min(last)
        } else {
            at.map_or(0, |at| at.saturating_sub(page))
        };
        let (id, rect) = self.rows[target];
        ui.ctx().memory_mut(|memory| memory.request_focus(id));
        ui.scroll_to_rect(rect, None);
    }
}

/// The height a list may have: down to the window's bottom edge from where the next row would go, less what the menu
/// draws after the list and its frame.
fn room(ui: &Ui, reserve: f32) -> f32 {
    let frame = f32::from(style::MENU_MARGIN.bottom) + 1.0;
    let bottom = ui.ctx().content_rect().bottom() - EDGE - frame;
    (bottom - ui.next_widget_position().y - reserve).max(MIN_LIST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(query: &str) -> Vec<String> {
        query.split_whitespace().map(str::to_lowercase).collect()
    }

    #[test]
    fn a_row_matches_when_its_label_has_every_word_whatever_the_case() {
        assert!(matches(&terms(""), "Screenshot"), "no words: every row");
        assert!(matches(&terms("SHOT"), "Screenshot"));
        assert!(matches(&terms("window menu"), "window-menu"), "words, not a phrase");
        assert!(matches(&terms("menu window"), "window-menu"), "in any order");
        assert!(matches(&terms("1280"), "1280 × 800"));
        assert!(!matches(&terms("shot reload"), "Screenshot"));
        assert!(!matches(&terms("dock"), "Run command…"));
    }

    #[test]
    fn a_search_of_spaces_does_not_narrow_the_menu() {
        let mut search = MenuSearch::default();
        search.query.push_str("   ");
        assert!(!search.is_searching());
        search.query.push('x');
        assert!(search.is_searching());
    }
}
