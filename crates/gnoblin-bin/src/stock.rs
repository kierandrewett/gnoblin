//! The stock desktop policy the compositor process runs with: the window manager, the portal dialogs, the window motion and
//! the observer that turns the accepted configuration document into compositor settings.
//!
//! The compositor holds mechanism and a minimal safe default: with no provider it places every window at the origin
//! (`NullWm`), refuses a portal request that needs a dialog (`no-ui`) and leaves its settings at their defaults. What the
//! desktop does by convention is registered here, in the process's [`ProviderSlots`], before the session serves:
//!
//! - the window manager that places and focuses windows while no client holds the tree, `gnoblin-std-wm`'s `Fallback`;
//! - the portal dialog UI, `gnoblin-std-portal`'s `PortalUi`;
//! - the window motion: the compositor's fades and placement tween last 200 ms, where the compositor's own default is none;
//! - the configuration observer, which turns the `window-management`, `accessibility` and `compositor` sections of the
//!   accepted document into settings: the window management policy and titlebar gestures, the magnifier and colour filter,
//!   and the visual bell. The keys, their kinds, defaults and encodings are the one table the compositor and this observer
//!   share, `gnoblin_config::observer`.
//!
//! This code was `libgnoblin-std`'s `providers.rs`; it moved here when the in-process shell stack was deleted, because the
//! compositor needs a window manager, dialogs and settings whether or not a shell runs.

use gnoblin_a11y::ColourFilter;
use gnoblin_compositor::providers::{ConfigObserver, ProviderSlots};
use gnoblin_config::VisualBellType;
use gnoblin_config::observer::{ColourMatrix, ObserverSettings, SettingGroup};
use gnoblin_config::{ColourFilter as ConfigColourFilter, Config, FocusMode as ConfiguredFocusMode, FocusNewWindows};
use gnoblin_wm_api::{DragConstraint, FocusMode, NewWindowFocus, WmOptions};

use crate::log;

/// The zoom used when a document turns the magnifier on without naming a factor. It is the schema's own default, so the two
/// never disagree.
const DEFAULT_ZOOM: f64 = 2.0;

/// How long the desktop's window fades and placement tween take, in milliseconds.
const STOCK_MOTION_MS: u32 = 200;

/// The size of the frame a portal dialog is first drawn into, before the compositor says how large an output is.
const DIALOG_FRAME: (usize, usize) = (1280, 800);

/// The provider slots of the stock desktop: the window manager, the portal dialogs, the configuration observer and the
/// window motion.
pub(crate) fn slots() -> ProviderSlots {
    let slots = ProviderSlots::new();
    register(&slots);
    slots
}

/// Registers the stock providers in `slots` and sets the desktop's window motion.
fn register(slots: &ProviderSlots) {
    if slots
        .set_window_manager(|| Box::<gnoblin_std_wm::Fallback>::default())
        .is_err()
    {
        log::warn!(area = "providers", "the window manager slot was already taken");
    }
    if slots
        .set_ui(|| Box::new(gnoblin_std_portal::PortalUi::new(DIALOG_FRAME.0, DIALOG_FRAME.1)))
        .is_err()
    {
        log::warn!(area = "providers", "the portal dialog slot was already taken");
    }
    let observer = Observer { slots: slots.clone() };
    if slots.set_config(|| Box::new(observer)).is_err() {
        log::warn!(area = "providers", "the configuration observer slot was already taken");
    }
    // The desktop's window motion is set as the session starts, not only when a document is accepted: a session that has no
    // document yet fades its windows too.
    for (key, value) in stock_motion().encode_group(SettingGroup::Motion) {
        if let Err(error) = slots.setting_set(key, &value) {
            log::warn!(area = "providers", "the compositor refused {key}: {error:?}");
        }
    }
}

/// The observer of the accepted document.
struct Observer {
    slots: ProviderSlots,
}

impl ConfigObserver for Observer {
    fn apply(&mut self, document: &str) {
        let config = match Config::from_json_bytes(document.as_bytes()) {
            Ok(config) => config,
            Err(error) => {
                log::warn!(
                    area = "providers",
                    "the configuration observer cannot read the document: {error}"
                );
                return;
            }
        };
        let mut refused = Vec::new();
        for (key, value) in settings_of(&config).encode() {
            if let Err(error) = self.slots.setting_set(key, &value) {
                refused.push(format!("{key} ({error:?})"));
            }
        }
        if !refused.is_empty() {
            log::warn!(area = "providers", "the compositor refused {}", refused.join(", "));
        }
    }
}

/// The compositor settings an accepted document means. Every key is sent every time ([`ObserverSettings::encode`]), so a
/// section the document leaves out puts its settings back to the defaults of the table, [`ObserverSettings::DEFAULT`].
fn settings_of(config: &Config) -> ObserverSettings {
    let table = ObserverSettings::DEFAULT;
    let wm = config.window_management.clone().unwrap_or_default();
    let defaults = table.wm;
    let options = WmOptions {
        edge_tiling: wm.edge_tiling.unwrap_or(defaults.edge_tiling),
        drag_constraint: wm
            .constrain_drag_to_work_area
            .map_or(defaults.drag_constraint, |constrain| {
                if constrain {
                    DragConstraint::WorkArea
                } else {
                    DragConstraint::MinimumStrip
                }
            }),
        new_window_focus: wm
            .focus_new_windows
            .map_or(defaults.new_window_focus, |focus| match focus {
                FocusNewWindows::Allow => NewWindowFocus::Allow,
                FocusNewWindows::Prevent => NewWindowFocus::Prevent,
            }),
        focus_mode: wm.focus_mode.map_or(defaults.focus_mode, |mode| match mode {
            ConfiguredFocusMode::Click => FocusMode::Click,
            ConfiguredFocusMode::Hover => FocusMode::Hover,
            ConfiguredFocusMode::HoverStrict => FocusMode::HoverStrict,
        }),
        focus_change_on_pointer_rest: wm
            .focus_change_on_pointer_rest
            .unwrap_or(defaults.focus_change_on_pointer_rest),
        raise_on_click: wm.raise_on_click.unwrap_or(defaults.raise_on_click),
        auto_raise: wm.auto_raise.unwrap_or(defaults.auto_raise),
        auto_raise_delay: wm
            .auto_raise_delay
            .and_then(|ms| u64::try_from(ms).ok())
            .unwrap_or(defaults.auto_raise_delay),
    };
    let a11y = config.accessibility.clone().unwrap_or_default();
    let zoom = if a11y.magnifier.unwrap_or(false) {
        a11y.magnifier_zoom.unwrap_or(DEFAULT_ZOOM)
    } else {
        1.0
    };
    let compositor = config.compositor.clone().unwrap_or_default();
    let bell_flash = if compositor.visual_bell.unwrap_or(false) {
        Some(compositor.visual_bell_type.unwrap_or(VisualBellType::FullscreenFlash))
    } else {
        None
    };
    ObserverSettings {
        wm: options,
        check_alive_timeout_ms: wm
            .check_alive_timeout
            .and_then(|ms| u64::try_from(ms).ok())
            .unwrap_or(table.check_alive_timeout_ms),
        titlebar_double_click: wm.action_double_click_titlebar.unwrap_or(table.titlebar_double_click),
        titlebar_middle_click: wm.action_middle_click_titlebar.unwrap_or(table.titlebar_middle_click),
        titlebar_right_click: wm.action_right_click_titlebar.unwrap_or(table.titlebar_right_click),
        zoom,
        colour_filter: a11y.colour_filter.and_then(colour_matrix),
        bell_flash,
        ..stock_motion()
    }
}

/// The desktop's window motion: the compositor's built-in fades and placement tween last as long as the stock look says. The
/// compositor's own default is none. The document has nothing to say about it yet (`animations` is a carried section that
/// nothing reads).
const fn stock_motion() -> ObserverSettings {
    ObserverSettings {
        map_fade_ms: STOCK_MOTION_MS,
        unmap_fade_ms: STOCK_MOTION_MS,
        retarget_ms: STOCK_MOTION_MS,
        ..ObserverSettings::DEFAULT
    }
}

/// The colour transform rows of a configured filter, or [`None`] when it leaves colours alone.
fn colour_matrix(filter: ConfigColourFilter) -> Option<ColourMatrix> {
    let filter = match filter {
        ConfigColourFilter::None => return None,
        ConfigColourFilter::Invert => ColourFilter::Invert,
        ConfigColourFilter::Greyscale => ColourFilter::Greyscale,
        ConfigColourFilter::Protanopia => ColourFilter::Protanopia,
        ConfigColourFilter::Deuteranopia => ColourFilter::Deuteranopia,
        ConfigColourFilter::Tritanopia => ColourFilter::Tritanopia,
    };
    Some(filter.matrix())
}

#[cfg(test)]
mod tests {
    use gnoblin_config::observer::{CHECK_ALIVE_TIMEOUT_MS, SettingValue};

    use super::*;

    /// What the observer sends for a document: every key of the table.
    fn settings(json: &str) -> Vec<(&'static str, SettingValue)> {
        settings_of(&Config::from_json_bytes(json.as_bytes()).expect("a valid document"))
            .encode()
            .collect()
    }

    fn value(settings: &[(&'static str, SettingValue)], key: &str) -> SettingValue {
        settings
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| panic!("{key} is not set"))
    }

    #[test]
    fn every_document_sets_the_desktops_window_motion_to_two_hundred_milliseconds() {
        for json in ["{}", r#"{"compositor": {"visual-bell": true}}"#] {
            let all = settings(json);
            for key in ["motion.map_fade_ms", "motion.unmap_fade_ms", "motion.retarget_ms"] {
                assert_eq!(value(&all, key), SettingValue::Uint(200), "{key} in {json}");
            }
        }
    }

    #[test]
    fn an_empty_document_puts_every_setting_back_to_its_default() {
        let all = settings("{}");
        assert_eq!(value(&all, "wm.edge_tiling"), SettingValue::Bool(false));
        assert_eq!(
            value(&all, "wm.drag_constraint"),
            SettingValue::Text("work_area".into())
        );
        assert_eq!(value(&all, "wm.new_window_focus"), SettingValue::Text("prevent".into()));
        assert_eq!(value(&all, "wm.focus_mode"), SettingValue::Text("click".into()));
        assert_eq!(value(&all, "wm.raise_on_click"), SettingValue::Bool(true));
        assert_eq!(value(&all, "wm.auto_raise_delay"), SettingValue::Uint(500));
        assert_eq!(
            value(&all, "wm.check_alive_timeout"),
            SettingValue::Uint(CHECK_ALIVE_TIMEOUT_MS)
        );
        assert_eq!(
            value(&all, "wm.titlebar.double_click"),
            SettingValue::Text("toggle-maximize".into())
        );
        assert_eq!(value(&all, "a11y.zoom"), SettingValue::Double(1.0));
        assert_eq!(value(&all, "a11y.filter"), SettingValue::Bytes(Vec::new()));
        assert_eq!(value(&all, "bell.flash"), SettingValue::Text("off".into()));
    }

    #[test]
    fn a_window_management_section_maps_each_leaf() {
        let all = settings(
            r#"{"window-management": {"edge-tiling": true, "constrain-drag-to-work-area": false, "focus-mode": "hover-strict", "check-alive-timeout": 1500, "focus-new-windows": "allow"}}"#,
        );
        assert_eq!(value(&all, "wm.edge_tiling"), SettingValue::Bool(true));
        assert_eq!(
            value(&all, "wm.drag_constraint"),
            SettingValue::Text("minimum_strip".into())
        );
        assert_eq!(value(&all, "wm.focus_mode"), SettingValue::Text("hover-strict".into()));
        assert_eq!(value(&all, "wm.check_alive_timeout"), SettingValue::Uint(1500));
        assert_eq!(value(&all, "wm.new_window_focus"), SettingValue::Text("allow".into()));
    }

    #[test]
    fn a_magnifier_without_a_factor_takes_the_schema_default_and_a_switched_off_one_is_the_identity() {
        assert_eq!(
            value(&settings(r#"{"accessibility": {"magnifier": true}}"#), "a11y.zoom"),
            SettingValue::Double(DEFAULT_ZOOM)
        );
        assert_eq!(
            value(
                &settings(r#"{"accessibility": {"magnifier": false, "magnifier-zoom": 4}}"#),
                "a11y.zoom"
            ),
            SettingValue::Double(1.0)
        );
    }

    #[test]
    fn a_colour_filter_is_the_twenty_cells_of_its_matrix() {
        let all = settings(r#"{"accessibility": {"colour-filter": "invert"}}"#);
        let expected: Vec<u8> = ColourFilter::Invert
            .matrix()
            .iter()
            .flatten()
            .flat_map(|cell| cell.to_le_bytes())
            .collect();
        assert_eq!(expected.len(), 80);
        assert_eq!(value(&all, "a11y.filter"), SettingValue::Bytes(expected));
        assert_eq!(
            value(
                &settings(r#"{"accessibility": {"colour-filter": "none"}}"#),
                "a11y.filter"
            ),
            SettingValue::Bytes(Vec::new())
        );
    }

    #[test]
    fn the_visual_bell_flashes_where_the_document_says_and_the_whole_screen_by_default() {
        assert_eq!(
            value(&settings(r#"{"compositor": {"visual-bell": true}}"#), "bell.flash"),
            SettingValue::Text("fullscreen".into())
        );
        assert_eq!(
            value(
                &settings(r#"{"compositor": {"visual-bell": true, "visual-bell-type": "frame-flash"}}"#),
                "bell.flash"
            ),
            SettingValue::Text("frame".into())
        );
        assert_eq!(
            value(
                &settings(r#"{"compositor": {"visual-bell-type": "frame-flash"}}"#),
                "bell.flash"
            ),
            SettingValue::Text("off".into())
        );
    }

    #[test]
    fn the_stock_slots_are_taken_once() {
        let slots = slots();
        assert!(slots.set_window_manager(|| unreachable!("the slot is taken")).is_err());
        assert!(slots.set_ui(|| unreachable!("the slot is taken")).is_err());
        assert!(slots.set_config(|| unreachable!("the slot is taken")).is_err());
    }
}
