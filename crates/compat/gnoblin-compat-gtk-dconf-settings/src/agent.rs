//! The dconf layer as a linked agent of the services role.
//!
//! This module is the composition the `gnoblin` binary makes: it writes this adapter's layer into
//! the session's runtime directory when the mode is on, and the guardian points dconf at it with
//! `DCONF_PROFILE`. A switched-off mode writes nothing and exports nothing.
//!
//! The runtime directory is per login and is not persisted, so the layer is written again at every
//! session start, and nothing a toolkit wrote is read back. The layer is also written again whenever
//! the compositor's `settings` object changes (a configuration reload, a plugin's write of
//! `gnoblin.appearance`), because that object is what the Settings portal serves: the layer and the
//! portal say the same thing, and a program that reads GSettings after the change reads the new value.

use std::path::{Path, PathBuf};

use gnoblin_compat_core::{Accent, AccentRgb, ColourScheme, DesktopSettings, Mode, Switch, settings_from_environment};
use gnoblin_service_core::{
    Host, LinkedAgent, ObjectId, ObjectView, Observation, RequestId, RequestOutcome, Tick, TypeKey, Value,
};

use crate::{Written, apply, publish};

/// The profile file name dconf reads `DCONF_PROFILE` from, beside the compiled database.
pub const PROFILE: &str = "profile";

/// The compiled database's file name, which the profile names.
pub const DATABASE: &str = "gnoblin.db";

/// The session's dconf profile directory, or [`None`] when the runtime directory is not set.
///
/// The guardian and the services role both compute it from `XDG_RUNTIME_DIR`, so the path the
/// layer is written to is the path the session exports.
#[must_use]
pub fn profile_directory() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|runtime| PathBuf::from(runtime).join("gnoblin").join("dconf"))
}

/// The directory, inside the profile directory, that the guardian puts first on `XDG_CONFIG_DIRS`. It holds only
/// `gtk-3.0/settings.ini`, which GTK 3 reads from every configuration directory.
pub const CONFIG_DIR: &str = "xdg";

/// The profile dconf reads: the Gnoblin layer first, then the user's own database for keys the
/// layer does not set.
#[must_use]
pub fn profile_text(directory: &Path) -> String {
    format!("file-db:{}\nuser-db:user\n", directory.join(DATABASE).display())
}

/// The `gtk-3.0/settings.ini` GTK 3 reads for the one setting GSettings does not carry: its dark variant. GTK 3 has no
/// colour-scheme key and ships no Adwaita-dark theme, so `gtk-application-prefer-dark-theme` is how a dark preference reaches
/// it: it loads the dark variant of the theme dconf names. A user's own `~/.config/gtk-3.0/settings.ini` is read after this
/// one and wins.
#[must_use]
pub fn gtk3_settings_text(settings: &DesktopSettings) -> String {
    let dark = settings.colour_scheme == ColourScheme::PreferDark;
    format!("[Settings]\ngtk-application-prefer-dark-theme={dark}\n")
}

/// Writes the layer for `settings` into `directory` when `mode` is on, and its profile and GTK 3's settings.ini beside it.
///
/// A switched-off mode writes nothing, so an earlier session's layer is left for the next one to
/// rewrite and is never read while the mode is off, because the guardian exports no profile.
///
/// # Errors
///
/// The I/O error when the keyfile, the profile or the settings.ini cannot be written.
pub fn write_layer(settings: &DesktopSettings, mode: Mode, directory: &Path) -> std::io::Result<Written> {
    let switch = Switch::from_enabled(mode != Mode::Off);
    let written = apply(&publish(settings), switch, directory)?;
    if switch.is_on() {
        std::fs::write(directory.join(PROFILE), profile_text(directory))?;
        let gtk3 = directory.join(CONFIG_DIR).join("gtk-3.0");
        std::fs::create_dir_all(&gtk3)?;
        std::fs::write(gtk3.join("settings.ini"), gtk3_settings_text(settings))?;
    }
    Ok(written)
}

/// The dconf layer as a linked agent of the services role.
///
/// It is not a bus agent and answers no request. It writes its layer when the role starts it, from the configuration and the
/// compositor's `settings` object as it stands then, and again each time that object changes.
pub struct DconfLayer {
    mode: Mode,
    /// Where the layer is written: known once the role has started the agent.
    directory: Option<PathBuf>,
    /// What the layer holds now.
    settings: DesktopSettings,
    /// The compositor's `settings` object, while there is one.
    object: Option<ObjectId>,
    /// The accent colour's red, green and blue as the object last said them, each in [0, 1], or outside it for no accent.
    accent: [Option<f64>; 3],
}

/// The object type whose properties the layer follows.
fn settings_type() -> TypeKey {
    TypeKey::gnoblin("settings")
}

/// The accent the object's three components name, or none when one is outside [0, 1], which is the portal's word for "no accent".
fn accent_of(red: f64, green: f64, blue: f64) -> Option<Accent> {
    let byte = |component: f64| {
        (0.0..=1.0)
            .contains(&component)
            .then(|| (component * 255.0).round() as u8)
    };
    Some(Accent::Hex(AccentRgb::new(byte(red)?, byte(green)?, byte(blue)?)))
}

impl DconfLayer {
    /// A layer for `mode`. It writes nothing until the role starts it.
    #[must_use]
    pub fn new(mode: Mode) -> DconfLayer {
        DconfLayer {
            mode,
            directory: None,
            settings: DesktopSettings::default(),
            object: None,
            accent: [None; 3],
        }
    }

    /// Takes `directory` for the layer, starts it from `settings` with the compositor's `settings` object laid over them when there
    /// is one, and writes it. Returns `false` when the layer cannot be written.
    fn begin(&mut self, directory: PathBuf, settings: DesktopSettings, current: Option<&ObjectView>) -> bool {
        self.directory = Some(directory);
        self.settings = settings;
        if let Some(view) = current {
            self.open(view);
        }
        self.write()
    }

    /// Takes the state of the compositor's `settings` object, which replaces whatever the layer held for the properties it names.
    fn open(&mut self, view: &ObjectView) {
        self.object = Some(view.id());
        self.accent = [None; 3];
        for (property, value) in view.properties() {
            self.follow(property, value);
        }
    }

    /// Lays one property of the `settings` object over the layer's settings. A property the layer has no key for (the document font,
    /// the text scale) and a value of another shape than the schema declares change nothing. Returns whether the settings changed.
    fn follow(&mut self, property: &str, value: &Value) -> bool {
        let before = self.settings.clone();
        let settings = &mut self.settings;
        match (property, value) {
            ("color_scheme", Value::Uint(scheme)) => {
                settings.colour_scheme = match scheme {
                    1 => ColourScheme::PreferDark,
                    2 => ColourScheme::PreferLight,
                    _ => ColourScheme::NoPreference,
                };
            }
            ("accent_red" | "accent_green" | "accent_blue", Value::Double(component)) => {
                let index = match property {
                    "accent_red" => 0,
                    "accent_green" => 1,
                    _ => 2,
                };
                self.accent[index] = Some(*component);
                if let [Some(red), Some(green), Some(blue)] = self.accent {
                    settings.accent = accent_of(red, green, blue);
                }
            }
            ("contrast", Value::Uint(contrast)) => settings.high_contrast = *contrast != 0,
            ("reduced_motion", Value::Uint(motion)) => settings.reduced_motion = *motion != 0,
            ("gtk_theme", Value::Text(name)) => settings.gtk_theme.clone_from(name),
            ("icon_theme", Value::Text(name)) => settings.icon_theme.clone_from(name),
            ("cursor_theme", Value::Text(name)) => settings.cursor_theme.clone_from(name),
            ("cursor_size", Value::Uint(size)) => {
                if let Ok(size) = u32::try_from(*size) {
                    settings.cursor_size = size;
                }
            }
            ("font_name", Value::Text(name)) => settings.font.clone_from(name),
            ("monospace_font_name", Value::Text(name)) => settings.monospace_font.clone_from(name),
            ("button_layout", Value::Text(layout)) => settings.button_layout.clone_from(layout),
            _ => {}
        }
        self.settings != before
    }

    /// Writes the layer for what it holds now. Returns `false` when it cannot be written.
    fn write(&self) -> bool {
        let Some(directory) = &self.directory else {
            return false;
        };
        match write_layer(&self.settings, self.mode, directory) {
            Ok(Written::Skipped) => true,
            Ok(written @ Written::Keyfile { compiled: true, .. }) => {
                crate::log::info!(area = "services", written = ?written, "the dconf layer is compiled");
                true
            }
            Ok(written) => {
                crate::log::warn!(area = "services", written = ?written, "the dconf layer is written but not compiled");
                true
            }
            Err(error) => {
                crate::log::warn!(area = "services", %error, "the dconf layer cannot be written");
                false
            }
        }
    }
}

impl LinkedAgent for DconfLayer {
    fn start(&mut self, host: &Host, _deadline: Tick) -> bool {
        let Some(directory) = profile_directory() else {
            crate::log::warn!(
                area = "services",
                "XDG_RUNTIME_DIR is not set, so no dconf layer is written"
            );
            return false;
        };
        // The subscription is what makes the connection deliver the object's changes to `observe`, and its snapshot is the state
        // those changes continue from, so a change made before the role started is in the first layer.
        let snapshot = match host.snapshot() {
            Ok(snapshot) => Some(snapshot),
            Err(error) => {
                crate::log::warn!(
                    area = "services",
                    %error,
                    "the dconf layer cannot follow the settings object, so it is written from the configuration alone"
                );
                None
            }
        };
        let current = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.objects().iter().find(|view| view.ty() == &settings_type()));
        self.begin(directory, settings_from_environment(), current)
    }

    fn answer(&self, _request: RequestId, _outcome: &RequestOutcome) {}

    fn observe(&mut self, observation: &Observation) {
        let changed = match observation {
            Observation::Opened { view, .. } if view.ty() == &settings_type() => {
                let before = self.settings.clone();
                self.open(view);
                self.settings != before
            }
            Observation::Changed {
                object,
                property,
                value,
                ..
            } if self.object == Some(*object) => self.follow(property, value),
            Observation::Closed { object, .. } if self.object == Some(*object) => {
                // The layer keeps what the object last said until a new one opens.
                self.object = None;
                false
            }
            _ => false,
        };
        if changed && self.write() {
            crate::log::info!(
                area = "services",
                "the dconf layer follows a change of the settings object"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CONFIG_DIR, DATABASE, DconfLayer, PROFILE, write_layer};
    use gnoblin_compat_core::{DesktopSettings, Mode};
    use gnoblin_service_core::{Fields, LinkedAgent, ObjectId, ObjectView, Observation, Revision, TypeKey, Value};

    fn keyfile(directory: &std::path::Path) -> String {
        std::fs::read_to_string(directory.join("keyfiles").join("gnoblin")).expect("the keyfile is written")
    }

    /// A configured cursor theme is the value the layer publishes, so GTK reads the cursor the
    /// configuration names.
    #[test]
    fn the_configured_cursor_theme_is_in_the_layer() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let settings = DesktopSettings {
            cursor_theme: "Breeze".to_owned(),
            cursor_size: 32,
            ..DesktopSettings::default()
        };
        write_layer(&settings, Mode::Portal, directory.path()).expect("the layer is written");
        let text = keyfile(directory.path());
        assert!(text.contains("cursor-theme='Breeze'"), "{text}");
        assert!(text.contains("cursor-size=32"), "{text}");
    }

    /// The profile names the compiled database the layer is written to, so dconf reads what the
    /// layer wrote and not the user's database alone.
    #[test]
    fn the_profile_names_the_layer_database() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        write_layer(&DesktopSettings::default(), Mode::Portal, directory.path()).expect("the layer is written");
        let profile = std::fs::read_to_string(directory.path().join(PROFILE)).expect("the profile is written");
        let database = directory.path().join(DATABASE);
        assert!(
            profile.starts_with(&format!("file-db:{}", database.display())),
            "{profile}"
        );
    }

    /// A switched-off mode writes no layer and no profile, so dconf has nothing from Gnoblin to read.
    #[test]
    fn a_switched_off_mode_writes_no_layer() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let target = directory.path().join("dconf");
        write_layer(&DesktopSettings::default(), Mode::Off, &target).expect("nothing to write");
        assert!(!target.exists());
    }

    fn gtk3_ini(directory: &std::path::Path) -> String {
        std::fs::read_to_string(directory.join(CONFIG_DIR).join("gtk-3.0").join("settings.ini"))
            .expect("the settings.ini is written")
    }

    /// GTK 3 has no colour-scheme key and no Adwaita-dark of its own, so the layer's settings.ini asks for the dark variant while
    /// the scheme prefers dark, and follows a change of the scheme.
    #[test]
    fn the_gtk3_settings_ini_asks_for_the_dark_variant_while_dark_is_preferred() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut layer = started(directory.path(), &settings_view(&[]));
        assert_eq!(
            gtk3_ini(directory.path()),
            "[Settings]\ngtk-application-prefer-dark-theme=false\n"
        );
        layer.observe(&changed(SETTINGS, "color_scheme", Value::Uint(1)));
        assert_eq!(
            gtk3_ini(directory.path()),
            "[Settings]\ngtk-application-prefer-dark-theme=true\n"
        );
        layer.observe(&changed(SETTINGS, "color_scheme", Value::Uint(2)));
        assert!(gtk3_ini(directory.path()).ends_with("=false\n"));
    }

    /// The id of the compositor's `settings` object in these tests.
    const SETTINGS: u64 = 7;

    /// The `settings` object with `properties` over the stock values the compositor creates it with.
    fn settings_view(properties: &[(&str, Value)]) -> ObjectView {
        let mut fields = Fields::from([
            ("color_scheme".to_owned(), Value::Uint(0)),
            ("accent_red".to_owned(), Value::Double(-1.0)),
            ("accent_green".to_owned(), Value::Double(-1.0)),
            ("accent_blue".to_owned(), Value::Double(-1.0)),
        ]);
        fields.extend(
            properties
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone())),
        );
        ObjectView::new(ObjectId::new(SETTINGS), TypeKey::gnoblin("settings"), fields)
    }

    fn changed(object: u64, property: &str, value: Value) -> Observation {
        Observation::Changed {
            object: ObjectId::new(object),
            property: property.to_owned(),
            value,
            revision: Revision::new(2),
        }
    }

    /// A layer that has started in `directory` over the stock settings and the `settings` object `current`.
    fn started(directory: &std::path::Path, current: &ObjectView) -> DconfLayer {
        let mut layer = DconfLayer::new(Mode::Portal);
        assert!(layer.begin(directory.to_path_buf(), DesktopSettings::default(), Some(current)));
        layer
    }

    /// A plugin's write of the colour scheme reaches the `settings` object while the session runs. The layer is written again with
    /// the new value, so a GSettings program started afterwards reads it, where it used to read the one the session started with.
    #[test]
    fn a_change_of_the_settings_object_rewrites_the_layer() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut layer = started(directory.path(), &settings_view(&[]));
        let text = keyfile(directory.path());
        assert!(text.contains("color-scheme='default'"), "{text}");

        layer.observe(&changed(SETTINGS, "color_scheme", Value::Uint(1)));
        let text = keyfile(directory.path());
        assert!(text.contains("color-scheme='prefer-dark'"), "{text}");

        layer.observe(&changed(SETTINGS, "color_scheme", Value::Uint(2)));
        let text = keyfile(directory.path());
        assert!(text.contains("color-scheme='prefer-light'"), "{text}");
    }

    /// A change made before the role subscribed is in the snapshot the agent starts from, and it wins over the stored configuration
    /// the agent read first: the object is what the portal serves.
    #[test]
    fn the_settings_object_at_start_wins_over_the_configuration() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let view = settings_view(&[
            ("color_scheme", Value::Uint(1)),
            ("cursor_theme", Value::Text("Breeze".into())),
        ]);
        started(directory.path(), &view);
        let text = keyfile(directory.path());
        assert!(text.contains("color-scheme='prefer-dark'"), "{text}");
        assert!(text.contains("cursor-theme='Breeze'"), "{text}");
    }

    /// The accent arrives as three properties, one change each. The layer names an accent once all three are in [0, 1], and drops it
    /// again when the object says none (a component outside that range).
    #[test]
    fn the_accent_is_written_once_its_three_components_are_known() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut layer = started(directory.path(), &settings_view(&[]));
        assert!(!keyfile(directory.path()).contains("accent-color"));

        // libadwaita's blue, #3584e4, in the three components the object carries.
        layer.observe(&changed(
            SETTINGS,
            "accent_red",
            Value::Double(f64::from(0x35_u8) / 255.0),
        ));
        layer.observe(&changed(
            SETTINGS,
            "accent_green",
            Value::Double(f64::from(0x84_u8) / 255.0),
        ));
        assert!(
            !keyfile(directory.path()).contains("accent-color"),
            "two of three components are no colour"
        );
        layer.observe(&changed(
            SETTINGS,
            "accent_blue",
            Value::Double(f64::from(0xe4_u8) / 255.0),
        ));
        let text = keyfile(directory.path());
        assert!(text.contains("accent-color='blue'"), "{text}");

        layer.observe(&changed(SETTINGS, "accent_red", Value::Double(-1.0)));
        let text = keyfile(directory.path());
        assert!(!text.contains("accent-color"), "{text}");
    }

    /// Only the `settings` object is followed, and only while it exists: a change of another object, and a change after the object
    /// closed, leave the layer as it was.
    #[test]
    fn another_object_and_a_closed_object_change_nothing() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut layer = started(directory.path(), &settings_view(&[]));
        layer.observe(&changed(SETTINGS + 1, "color_scheme", Value::Uint(1)));
        assert!(keyfile(directory.path()).contains("color-scheme='default'"));

        layer.observe(&Observation::Closed {
            object: ObjectId::new(SETTINGS),
            revision: Revision::new(3),
        });
        layer.observe(&changed(SETTINGS, "color_scheme", Value::Uint(1)));
        assert!(keyfile(directory.path()).contains("color-scheme='default'"));
    }

    /// An object of the same type that opens again (the compositor restarted its graph) is followed from its own state.
    #[test]
    fn a_settings_object_that_opens_is_followed_from_its_state() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut layer = DconfLayer::new(Mode::Portal);
        assert!(layer.begin(directory.path().to_path_buf(), DesktopSettings::default(), None));
        layer.observe(&Observation::Opened {
            view: settings_view(&[("color_scheme", Value::Uint(2))]),
            revision: Revision::new(4),
        });
        assert!(keyfile(directory.path()).contains("color-scheme='prefer-light'"));
        layer.observe(&changed(SETTINGS, "color_scheme", Value::Uint(1)));
        assert!(keyfile(directory.path()).contains("color-scheme='prefer-dark'"));
    }
}
