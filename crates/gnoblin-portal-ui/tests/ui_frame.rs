//! The dialog frame runs any [`DialogUi`], not only the portal's own dialog kinds.

use egui::{Key, Ui};
use gnoblin_dialog_api::style::{DialogScheme, DialogStyle};
use gnoblin_portal_core::model::{ScreenKey, Settled};
use gnoblin_portal_ui::ui::{DialogFrame, DialogUi, Setup, key_events};
use gnoblin_types::Tick;

/// A dialog kind the dialog frame has never heard of: it settles as denied on Escape.
struct Probe;

impl DialogUi for Probe {
    fn show(&mut self, ui: &mut Ui, _now: Tick) -> Option<Settled> {
        ui.label("probe");
        if ui.input(|input| input.key_pressed(Key::Escape)) {
            Some(Settled::Denied)
        } else {
            None
        }
    }
}

fn dialog_frame() -> DialogFrame {
    DialogFrame::new(Setup {
        width: 320,
        height: 160,
        reduced_motion: true,
        scheme: DialogScheme::Dark,
        style: DialogStyle::default(),
    })
}

#[test]
fn the_plugin_settles_any_dialog_kind() {
    let mut dialog_frame = dialog_frame();
    let mut probe = Probe;
    dialog_frame.layout(&mut probe, Tick::new(0));
    assert_eq!(dialog_frame.run(&mut probe, Vec::new(), Tick::new(0)), None);
    assert_eq!(
        dialog_frame.run(&mut probe, key_events(ScreenKey::Escape, false), Tick::new(0)),
        Some(Settled::Denied)
    );
}
