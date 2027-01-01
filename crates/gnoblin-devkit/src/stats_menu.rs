//! The *Stats* submenu of the devkit's menu: for each panel of the stats overlay a switch and the slot it is in.
//!
//! The submenu lists the panels ([`Panel::ALL`]) as rows, each with a check for whether it is shown and its slot beside
//! it. A row opens a menu of its own: *Show*, which switches the panel, then the six slots ([`Slot::ALL`]) as one
//! choice.
//! A change applies at once (the overlay reads the layout every frame) and the window keeps it in the state file.

use eframe::egui::{self, containers::menu::SubMenu};
use gnoblin_devkit::layout::{Layout, Panel, Slot};

use crate::style::{self, Mark, Row, colour};

/// The fixed texts of the submenu.
pub mod label {
    pub const STATS: &str = "Stats";
    pub const SHOW: &str = "Show";
    pub const SLOT: &str = "Slot";
    pub const SHOWN: &str = " shown";
}

/// What a click in the submenu asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatsChange {
    /// Show or hide a panel.
    Show(Panel, bool),
    /// Move a panel to a slot.
    Move(Panel, Slot),
}

/// What the *Stats* row says beside it: how many panels are shown.
#[must_use]
pub fn state(layout: &Layout) -> String {
    format!("{}{}", layout.shown(), label::SHOWN)
}

/// The submenu's body: a row for each panel, each opening its switch and its slots. Answers what was clicked.
pub fn stats_menu(ui: &mut egui::Ui, layout: &Layout) -> Option<StatsChange> {
    let painter = ui.painter().clone();
    let rows: Vec<Row<'_>> = Panel::ALL
        .iter()
        .map(|panel| {
            Row::new(panel.label())
                .mark(Mark::Check(layout.is_on(*panel)))
                .state(layout.slot(*panel).label(), colour::TEXT_BACKDROP)
                .submenu()
        })
        .collect();
    ui.set_width(style::menu_width(rows.iter().map(|row| row.width(&painter))));
    let mut change = None;
    for (panel, row) in Panel::ALL.into_iter().zip(rows) {
        let response = style::row(ui, row);
        SubMenu::new().show(ui, &response, |ui| {
            if let Some(asked) = panel_menu(ui, panel, layout) {
                change = Some(asked);
            }
        });
    }
    change
}

/// One panel's menu: *Show*, which flips its switch, then the slots with the panel's marked.
fn panel_menu(ui: &mut egui::Ui, panel: Panel, layout: &Layout) -> Option<StatsChange> {
    let painter = ui.painter().clone();
    let slot = layout.slot(panel);
    ui.set_width(style::menu_width(
        Slot::ALL
            .iter()
            .map(|slot| Row::new(slot.label()).mark(Mark::Radio(true)).width(&painter))
            .chain([Row::new(label::SHOW).mark(Mark::Check(true)).width(&painter)])
            .chain([style::header_width(&painter, label::SLOT)]),
    ));
    let mut change = None;
    if style::row(ui, Row::new(label::SHOW).mark(Mark::Check(layout.is_on(panel)))).clicked() {
        change = Some(StatsChange::Show(panel, !layout.is_on(panel)));
    }
    style::separator(ui);
    style::header(ui, label::SLOT);
    for choice in Slot::ALL {
        if style::row(ui, Row::new(choice.label()).mark(Mark::Radio(slot == choice))).clicked() && slot != choice {
            change = Some(StatsChange::Move(panel, choice));
        }
    }
    change
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_counts_what_is_shown() {
        let mut layout = Layout::default();
        assert_eq!(state(&layout), "10 shown");
        layout.set_on(Panel::LogTail, true);
        assert_eq!(state(&layout), "11 shown");
        layout.set_on(Panel::Plugins, false);
        layout.set_on(Panel::Session, false);
        assert_eq!(state(&layout), "9 shown");
    }
}
