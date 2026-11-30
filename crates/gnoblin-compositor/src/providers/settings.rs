//! The compositor settings a configuration observer sets by key (`setting_set`).
//!
//! The mechanism is core's (the frame's zoom and colour passes, the node effect that flashes, the seat policy the engine
//! publishes); what a document means by "invert", "2x" or "hover" is the provider's. The keys, the kind of value each takes,
//! the defaults and the encodings are one table, [`gnoblin_config::observer`], which std's observer writes with and this
//! module reads with; this module is the only place that knows what each value does to the session.

use std::time::Duration;

use gnoblin_config::VisualBellType;
use gnoblin_config::observer::{ObserverSettings, SettingGroup};
pub use gnoblin_config::observer::{SettingError, SettingValue};
use gnoblin_render_frame::frame::{MAX_ZOOM, MIN_ZOOM};
use gnoblin_wayland::{BellFlash, ControlHandle, MotionPolicy, Setting, TitlebarActions};
use gnoblin_wm_api::WmOptions;

/// What a key changed, for the engine to be told.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum SettingEffect {
    /// The window management options, titlebar gestures and check-alive timeout, as a set.
    WindowManagement {
        options: WmOptions,
        titlebar: TitlebarActions,
        check_alive_timeout: Duration,
    },
    /// One compositor setting.
    Compositor(Setting),
}

impl SettingEffect {
    /// Tells the session.
    pub(super) fn deliver(self, control: &ControlHandle) {
        match self {
            Self::WindowManagement {
                options,
                titlebar,
                check_alive_timeout,
            } => control.set_window_management(options, titlebar, check_alive_timeout),
            Self::Compositor(setting) => control.setting_set(setting),
        }
    }
}

/// The groups in the order a session that attaches is told them.
const GROUPS: [SettingGroup; 5] = [
    SettingGroup::WindowManagement,
    SettingGroup::Zoom,
    SettingGroup::ColourFilter,
    SettingGroup::BellFlash,
    SettingGroup::Motion,
];

/// The values set so far, which are applied again when the session attaches after they were set.
#[derive(Clone, Debug, Default)]
pub(super) struct HeldSettings {
    /// What every key set so far says, over the values the session starts with.
    values: ObserverSettings,
    /// The groups a key was set in. Before one is, the engine keeps what it started with: for the window management set
    /// the defaults, for the window motion instant parts.
    set: Vec<SettingGroup>,
}

impl HeldSettings {
    /// Sets `key`, and says what the session must be told. A key that is refused changes nothing.
    pub(super) fn set(&mut self, key: &str, value: &SettingValue) -> Result<SettingEffect, SettingError> {
        let group = self.values.set(key, value)?.group;
        if !self.set.contains(&group) {
            self.set.push(group);
        }
        Ok(self.effect(group))
    }

    /// What the session is told for `group`, from the values held.
    fn effect(&self, group: SettingGroup) -> SettingEffect {
        let values = &self.values;
        match group {
            SettingGroup::WindowManagement => SettingEffect::WindowManagement {
                options: values.wm,
                titlebar: TitlebarActions {
                    double_click: values.titlebar_double_click,
                    middle_click: values.titlebar_middle_click,
                    right_click: values.titlebar_right_click,
                },
                check_alive_timeout: Duration::from_millis(values.check_alive_timeout_ms),
            },
            SettingGroup::Zoom => {
                // A zoom of one is the identity and is no magnifier; one past the frame's ceiling is clamped, not dropped.
                let zoom = values.zoom.clamp(f64::from(MIN_ZOOM), f64::from(MAX_ZOOM)) as f32;
                SettingEffect::Compositor(Setting::Zoom((zoom > MIN_ZOOM).then_some(zoom)))
            }
            SettingGroup::ColourFilter => SettingEffect::Compositor(Setting::ColourFilter(values.colour_filter)),
            SettingGroup::BellFlash => SettingEffect::Compositor(Setting::BellFlash(match values.bell_flash {
                None => BellFlash::Off,
                Some(VisualBellType::FrameFlash) => BellFlash::Frame,
                Some(VisualBellType::FullscreenFlash) => BellFlash::Fullscreen,
            })),
            SettingGroup::Motion => SettingEffect::Compositor(Setting::Motion(MotionPolicy {
                map_fade_ms: values.map_fade_ms,
                unmap_fade_ms: values.unmap_fade_ms,
                retarget_ms: values.retarget_ms,
            })),
        }
    }

    /// Everything set so far, for a session that attaches after it was set.
    pub(super) fn all(&self) -> Vec<SettingEffect> {
        GROUPS
            .into_iter()
            .filter(|group| self.set.contains(group))
            .map(|group| self.effect(group))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_config::TitlebarAction;
    use gnoblin_config::observer::{KEYS, encode_colour_matrix};
    use gnoblin_wm_api::FocusMode;

    #[test]
    fn the_motion_keys_set_the_parts_of_one_policy_and_the_parts_not_set_are_instant() {
        let mut settings = HeldSettings::default();
        assert!(settings.all().is_empty(), "nothing is set until a provider sets it");
        assert_eq!(
            settings.set("motion.map_fade_ms", &SettingValue::Uint(200)),
            Ok(SettingEffect::Compositor(Setting::Motion(MotionPolicy {
                map_fade_ms: 200,
                unmap_fade_ms: 0,
                retarget_ms: 0,
            })))
        );
        settings
            .set("motion.unmap_fade_ms", &SettingValue::Uint(150))
            .expect("a length");
        let last = settings
            .set("motion.retarget_ms", &SettingValue::Uint(100))
            .expect("a length");
        let policy = MotionPolicy {
            map_fade_ms: 200,
            unmap_fade_ms: 150,
            retarget_ms: 100,
        };
        assert_eq!(last, SettingEffect::Compositor(Setting::Motion(policy)));
        assert!(
            settings
                .all()
                .contains(&SettingEffect::Compositor(Setting::Motion(policy)))
        );
        assert!(
            settings
                .set("motion.map_fade_ms", &SettingValue::Text("fast".into()))
                .is_err()
        );
    }

    #[test]
    fn a_zoom_above_the_identity_is_a_magnifier_and_clamped_to_the_frames_ceiling() {
        let mut settings = HeldSettings::default();
        assert_eq!(
            settings.set("a11y.zoom", &SettingValue::Double(2.0)),
            Ok(SettingEffect::Compositor(Setting::Zoom(Some(2.0))))
        );
        assert_eq!(
            settings.set("a11y.zoom", &SettingValue::Double(32.0)),
            Ok(SettingEffect::Compositor(Setting::Zoom(Some(MAX_ZOOM))))
        );
        assert_eq!(
            settings.set("a11y.zoom", &SettingValue::Double(1.0)),
            Ok(SettingEffect::Compositor(Setting::Zoom(None))),
            "a zoom of one is no magnifier"
        );
        assert!(settings.set("a11y.zoom", &SettingValue::Double(f64::NAN)).is_err());
    }

    #[test]
    fn a_colour_matrix_is_eighty_bytes_or_nothing() {
        let mut settings = HeldSettings::default();
        let invert = [
            [-1.0, 0.0, 0.0, 0.0, 1.0],
            [0.0, -1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0, 0.0],
        ];
        assert_eq!(
            settings.set("a11y.filter", &SettingValue::Bytes(encode_colour_matrix(&invert))),
            Ok(SettingEffect::Compositor(Setting::ColourFilter(Some(invert))))
        );
        assert_eq!(
            settings.set("a11y.filter", &SettingValue::Bytes(Vec::new())),
            Ok(SettingEffect::Compositor(Setting::ColourFilter(None)))
        );
        assert!(matches!(
            settings.set("a11y.filter", &SettingValue::Bytes(vec![0; 12])),
            Err(SettingError::Refused(_))
        ));
        let mut nan = encode_colour_matrix(&invert);
        nan[0..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(settings.set("a11y.filter", &SettingValue::Bytes(nan)).is_err());
        assert_eq!(
            settings.set("a11y.filter", &SettingValue::Text("invert".into())),
            Err(SettingError::WrongType("bytes"))
        );
    }

    #[test]
    fn the_bell_flash_takes_three_names() {
        let mut settings = HeldSettings::default();
        for (name, flash) in [
            ("off", BellFlash::Off),
            ("frame", BellFlash::Frame),
            ("fullscreen", BellFlash::Fullscreen),
        ] {
            assert_eq!(
                settings.set("bell.flash", &SettingValue::Text(name.into())),
                Ok(SettingEffect::Compositor(Setting::BellFlash(flash)))
            );
        }
        assert!(settings.set("bell.flash", &SettingValue::Text("blink".into())).is_err());
    }

    #[test]
    fn each_window_management_key_changes_one_field_and_answers_the_whole_set() {
        let mut settings = HeldSettings::default();
        settings.set("wm.edge_tiling", &SettingValue::Bool(true)).expect("sets");
        settings
            .set("wm.focus_mode", &SettingValue::Text("hover-strict".into()))
            .expect("sets");
        settings
            .set("wm.auto_raise_delay", &SettingValue::Uint(250))
            .expect("sets");
        settings
            .set("wm.titlebar.double_click", &SettingValue::Text("minimize".into()))
            .expect("sets");
        let Ok(SettingEffect::WindowManagement {
            options,
            titlebar,
            check_alive_timeout,
        }) = settings.set("wm.check_alive_timeout", &SettingValue::Uint(1500))
        else {
            panic!("a window management key answers the window management set");
        };
        assert!(options.edge_tiling);
        assert_eq!(options.focus_mode, FocusMode::HoverStrict);
        assert_eq!(options.auto_raise_delay, 250);
        assert!(options.raise_on_click, "an unset key keeps its default");
        assert_eq!(titlebar.double_click, TitlebarAction::Minimize);
        assert_eq!(titlebar.right_click, TitlebarActions::default().right_click);
        assert_eq!(check_alive_timeout, Duration::from_millis(1500));
    }

    #[test]
    fn a_wrong_kind_a_bad_name_and_an_unknown_key_are_refused_apart() {
        let mut settings = HeldSettings::default();
        assert_eq!(
            settings.set("nope", &SettingValue::Bool(true)),
            Err(SettingError::UnknownKey)
        );
        assert_eq!(
            settings.set("wm.edge_tiling", &SettingValue::Text("yes".into())),
            Err(SettingError::WrongType("a boolean"))
        );
        assert!(matches!(
            settings.set("wm.focus_mode", &SettingValue::Text("sideways".into())),
            Err(SettingError::Refused(_))
        ));
        assert!(matches!(
            settings.set("wm.auto_raise_delay", &SettingValue::Int(-1)),
            Err(SettingError::Refused(_))
        ));
        assert!(settings.all().is_empty(), "a refused key is not kept");
    }

    #[test]
    fn what_was_set_before_the_session_attached_is_applied_when_it_does() {
        let mut settings = HeldSettings::default();
        assert!(settings.all().is_empty(), "nothing set, nothing to apply");
        settings
            .set("bell.flash", &SettingValue::Text("frame".into()))
            .expect("sets");
        settings
            .set("wm.raise_on_click", &SettingValue::Bool(false))
            .expect("sets");
        let all = settings.all();
        assert_eq!(all.len(), 2);
        assert!(all.contains(&SettingEffect::Compositor(Setting::BellFlash(BellFlash::Frame))));
    }

    #[test]
    fn the_tables_defaults_are_what_the_engine_starts_with() {
        // Before an observer sets a window management key the engine runs its own configuration; the first key sends the
        // whole set, so the keys not set must be what the engine already had.
        let engine = gnoblin_wayland::Config::default();
        let defaults = ObserverSettings::DEFAULT;
        assert_eq!(defaults.wm, engine.wm);
        assert_eq!(
            Duration::from_millis(defaults.check_alive_timeout_ms),
            engine.check_alive_timeout
        );
        let Some(SettingEffect::WindowManagement { titlebar, .. }) = HeldSettings::default()
            .set("wm.edge_tiling", &SettingValue::Bool(false))
            .ok()
        else {
            panic!("a window management key answers the window management set");
        };
        assert_eq!(titlebar, TitlebarActions::default());
        assert_eq!(
            HeldSettings::default().set("motion.retarget_ms", &SettingValue::Uint(0)),
            Ok(SettingEffect::Compositor(Setting::Motion(MotionPolicy::INSTANT)))
        );
    }

    #[test]
    fn every_key_std_can_write_is_one_the_session_takes() {
        let mut settings = HeldSettings::default();
        let written = ObserverSettings {
            zoom: 3.0,
            colour_filter: Some([[0.5; 5]; 4]),
            bell_flash: Some(VisualBellType::FullscreenFlash),
            map_fade_ms: 40,
            ..ObserverSettings::DEFAULT
        };
        for key in KEYS {
            settings
                .set(key.name, &key.encode(&written))
                .unwrap_or_else(|error| panic!("{}: {error}", key.name));
        }
        assert_eq!(
            settings.all(),
            vec![
                settings.effect(SettingGroup::WindowManagement),
                SettingEffect::Compositor(Setting::Zoom(Some(3.0))),
                SettingEffect::Compositor(Setting::ColourFilter(Some([[0.5; 5]; 4]))),
                SettingEffect::Compositor(Setting::BellFlash(BellFlash::Fullscreen)),
                SettingEffect::Compositor(Setting::Motion(MotionPolicy {
                    map_fade_ms: 40,
                    ..MotionPolicy::INSTANT
                })),
            ],
            "every group the table has is applied, in order"
        );
    }
}
