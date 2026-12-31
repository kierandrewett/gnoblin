//! The *Stats* submenu of the devkit's menu: for each panel of the stats overlay a switch and the slot it is in.
//!
//! The submenu lists the panels ([`Panel::ALL`]) as rows, each with a check for whether it is shown and its slot beside
//! it. A row opens a menu of its own: *Show*, which switches the panel, then the six slots ([`Slot::ALL`]) as one
//! choice.
//! A change applies at once (the overlay reads the layout every frame) and the window keeps it in the state file.

use eframe::egui::{self, containers::menu::SubMenu};
use gnoblin_devkit::layout::{Layout, Panel, Slot};

use crate::app::list_menu;
use crate::search::List;
use crate::style::{Mark, Row, colour};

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

/// The *Stats* rows: a row for each panel, each opening its switch and its slots. In a search the rows come one after
/// the other with the rest of the menu's, and a panel's row switches it (its slot is beside it). Answers what was
/// picked.
pub fn stats_menu(ui: &mut egui::Ui, list: &mut List, layout: &Layout) -> Option<StatsChange> {
    list.section(ui, None, label::STATS);
    let mut change = None;
    for panel in Panel::ALL {
        let row = Row::new(panel.label())
            .mark(Mark::Check(layout.is_on(panel)))
            .state(layout.slot(panel).label(), colour::TEXT_BACKDROP);
        if list.is_flat() {
            if list.row(ui, row).is_some_and(|hit| hit.picked) {
                change = Some(StatsChange::Show(panel, !layout.is_on(panel)));
            }
        } else if let Some(hit) = list.row(ui, row.submenu()) {
            SubMenu::new().show(ui, &hit.response, |ui| {
                let (asked, _) = list_menu(ui, &[], |ui, list| panel_menu(ui, list, panel, layout));
                if let Some(asked) = asked {
                    change = Some(asked);
                }
            });
        }
    }
    change
}

/// One panel's rows: *Show*, which flips its switch, then the slots with the panel's marked.
fn panel_menu(ui: &mut egui::Ui, list: &mut List, panel: Panel, layout: &Layout) -> Option<StatsChange> {
    let slot = layout.slot(panel);
    let mut change = None;
    let show = Row::new(label::SHOW).mark(Mark::Check(layout.is_on(panel)));
    if list.row(ui, show).is_some_and(|hit| hit.picked) {
        change = Some(StatsChange::Show(panel, !layout.is_on(panel)));
    }
    list.rule(ui);
    list.section(ui, Some(label::SLOT), label::SLOT);
    for choice in Slot::ALL {
        let row = Row::new(choice.label()).mark(Mark::Radio(slot == choice));
        if list.row(ui, row).is_some_and(|hit| hit.picked) && slot != choice {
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
