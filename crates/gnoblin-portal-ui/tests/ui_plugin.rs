//! The plugin runs any [`DialogUi`], not only the portal's own dialog kinds.

use egui::{Key, Ui};
use gnoblin_portal_core::model::{ScreenKey, Settled};
use gnoblin_portal_ui::style::DialogStyle;
use gnoblin_portal_ui::ui::{DialogPlugin, DialogScheme, DialogUi, Setup, key_events};
use gnoblin_types::Tick;

/// A dialog kind the plugin has never heard of: it settles as denied on Escape.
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

fn plugin() -> DialogPlugin {
    DialogPlugin::new(Setup {
        width: 320,
        height: 160,
        reduced_motion: true,
        scheme: DialogScheme::Dark,
        style: DialogStyle::default(),
    })
}

#[test]
fn the_plugin_settles_any_dialog_kind() {
    let mut plugin = plugin();
    let mut probe = Probe;
    plugin.layout(&mut probe, Tick::new(0));
    assert_eq!(plugin.run(&mut probe, Vec::new(), Tick::new(0)), None);
    assert_eq!(
        plugin.run(&mut probe, key_events(ScreenKey::Escape, false), Tick::new(0)),
        Some(Settled::Denied)
    );
}
