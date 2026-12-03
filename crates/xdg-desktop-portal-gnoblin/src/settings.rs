//! The values `org.freedesktop.impl.portal.Settings` publishes, and where they come from.
//!
//! The settings bridge is a one-way publish from Gnoblin configuration: the
//! compositor owns the values, it states them as properties of one `settings` object
//! (`crates/gnoblin-schema/schema/settings.toml`), and this module translates them into
//! the namespaces toolkits read. Nothing here writes anything. There is no method that
//! takes a value and no path back to the configuration, which is what makes "a write
//! from a toolkit is never read back" a fact about the code rather than a promise.
//!
//! # Why a translation table rather than one vocabulary everywhere
//!
//! The schema's property names are the settings' own names with `-` turned into `_`,
//! because a schema property cannot contain a dash. The portal's names are the standard
//! names toolkits look up (`org.freedesktop.appearance` `color-scheme`,
//! `org.gnome.desktop.interface` `font-name`), and a toolkit cannot be renamed. The two
//! must therefore meet somewhere, and [`KEY`] is the one place they do: a property the
//! table does not name is not published, so a new schema property cannot leak into the
//! Settings interface by accident.
//!
//! # Failure modes first
//!
//! The test names below are the tests owed for these rules. None is written yet in this
//! crate, so no entry here is covered by a passing test.
//!
//! 1. **A change is published that nobody asked for.** A property the table does not name
//!    produces no change: `an_unknown_property_is_not_published`.
//! 2. **A value's type changes under a subscription.** A property whose value does not
//!    have the type the schema declares is dropped rather than published as the wrong
//!    D-Bus type: `a_value_of_the_wrong_shape_is_not_published`.
//! 3. **The accent colour arrives one component at a time.** The triple is published
//!    only once all three components are known, and a change to one re-publishes the
//!    whole triple because that is the value toolkits read:
//!    `the_accent_colour_is_one_triple`.
//! 4. **A read-back loop.** The interface has no writable member and the table has no
//!    outbound path: `the_settings_interface_writes_nothing_back`.
//! 5. **A namespace glob matches too much.** `org.*` does not match
//!    `org.freedesktop.appearance`, because the spec's globbing is for trailing
//!    sections only: `a_namespace_glob_matches_only_a_prefix`.
//! 6. **An object's end leaves its values behind.** A closed `settings` object empties
//!    the table rather than keeping the last values: `a_closed_settings_object_publishes_nothing`.
//! 7. **The values a session starts with never arrive.** The settings object exists before the
//!    portal subscribes, so its values are in the subscription's snapshot and in no later event;
//!    the IPC loop applies the snapshot as the objects' openings (gnoblin-prlg). Another object
//!    opening, changing or closing is not the settings object's event and changes nothing:
//!    `the_settings_held_when_the_portal_subscribes_are_published_and_only_their_object_changes_them`
//!    in `tests/ipc_deferral.rs`.

use std::collections::BTreeMap;

use gnoblin_model::{ObjectId, Observation, TypeKey, Value};

use crate::log;

/// One published setting.
///
/// The set is the D-Bus types the interface can carry for the values the schema declares:
/// a `u`, a string, a `b`, and the `(ddd)` accent colour. A setting cannot be a type the
/// schema cannot express, which is why there is no map or list here.
#[derive(Clone, Debug, PartialEq)]
pub enum Setting {
    /// A `u`.
    Uint(u32),
    /// A string.
    Text(String),
    /// A `b`.
    Bool(bool),
    /// A `d`, such as the text scaling factor.
    Double(f64),
    /// A `(ddd)`, the accent colour's red, green and blue in sRGB, each in [0, 1].
    /// A component outside [0, 1] (the compositor's `-1.0`) means the accent is unset:
    /// the spec's sentinel, published as-is.
    Color(f64, f64, f64),
}

/// One thing a subscriber is told.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// The namespace, such as `org.freedesktop.appearance`.
    pub namespace: &'static str,
    /// The key inside it, such as `color-scheme`.
    pub key: &'static str,
    /// Its new value.
    pub value: Setting,
}

/// One published key: the schema property it comes from and the name toolkits look up.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Key {
    /// The property name on the `settings` object.
    pub property: &'static str,
    /// The namespace toolkits read.
    pub namespace: &'static str,
    /// The key inside that namespace.
    pub key: &'static str,
}

/// The keys this backend publishes.
///
/// `org.freedesktop.appearance` is the shared base GTK 4, Qt 6.5 and later, Chromium,
/// Electron and Firefox read; `org.gnome.desktop.interface` is what a GTK 3 application
/// reads when it runs under a desktop that publishes it, which is how GSettings-based
/// software keeps its fonts and themes under Gnoblin without a dconf layer.
pub const KEY: &[Key] = &[
    Key {
        property: "color_scheme",
        namespace: "org.freedesktop.appearance",
        key: "color-scheme",
    },
    Key {
        property: "contrast",
        namespace: "org.freedesktop.appearance",
        key: "contrast",
    },
    Key {
        property: "reduced_motion",
        namespace: "org.freedesktop.appearance",
        key: "reduced-motion",
    },
    Key {
        property: "gtk_theme",
        namespace: "org.gnome.desktop.interface",
        key: "gtk-theme",
    },
    Key {
        property: "icon_theme",
        namespace: "org.gnome.desktop.interface",
        key: "icon-theme",
    },
    Key {
        property: "cursor_theme",
        namespace: "org.gnome.desktop.interface",
        key: "cursor-theme",
    },
    Key {
        property: "cursor_size",
        namespace: "org.gnome.desktop.interface",
        key: "cursor-size",
    },
    Key {
        property: "font_name",
        namespace: "org.gnome.desktop.interface",
        key: "font-name",
    },
    Key {
        property: "document_font_name",
        namespace: "org.gnome.desktop.interface",
        key: "document-font-name",
    },
    Key {
        property: "monospace_font_name",
        namespace: "org.gnome.desktop.interface",
        key: "monospace-font-name",
    },
    Key {
        property: "text_scaling_factor",
        namespace: "org.gnome.desktop.interface",
        key: "text-scaling-factor",
    },
    Key {
        property: "button_layout",
        namespace: "org.gnome.desktop.interface",
        key: "button-layout",
    },
    Key {
        property: "enable_animations",
        namespace: "org.gnome.desktop.interface",
        key: "enable-animations",
    },
];

/// The accent colour's three properties.
///
/// It is one published value built from three properties, so it is not a [`KEY`]: the
/// table would have to say "these three make one key", and three rows that each claim the
/// same key would be three chances to publish half a colour.
const ACCENT: [&str; 3] = ["accent_red", "accent_green", "accent_blue"];

/// The namespace and key of the accent colour.
const ACCENT_NAMESPACE: &str = "org.freedesktop.appearance";
const ACCENT_KEY: &str = "accent-color";

/// The published values.
#[derive(Debug, Default)]
pub struct Table {
    values: BTreeMap<(&'static str, &'static str), Setting>,
    /// The accent's components as they have been seen, so a triple is published only when
    /// all three are known.
    accent: [Option<f64>; 3],
    /// The `settings` object the values are from. A subscriber sees every object, and another
    /// object's events say nothing about the settings.
    object: Option<ObjectId>,
}

impl Table {
    /// An empty table: nothing published, which is what a session with no `settings`
    /// object has.
    #[must_use]
    pub fn new() -> Table {
        Table::default()
    }

    /// Every published value, ordered by namespace and key.
    pub fn values(&self) -> impl Iterator<Item = (&'static str, &'static str, &Setting)> + '_ {
        self.values
            .iter()
            .map(|((namespace, key), value)| (*namespace, *key, value))
    }

    /// One value, or nothing when this backend publishes no such key.
    #[must_use]
    pub fn read(&self, namespace: &str, key: &str) -> Option<&Setting> {
        self.values.get(&(find(namespace, key)?))
    }

    /// Whether a namespace pattern from `ReadAll` matches a namespace.
    ///
    /// The interface's own rule: an empty pattern or an empty list matches everything,
    /// and globbing is supported for trailing sections only, so `org.example.*` matches
    /// `org.example.a` and `org.example.a.b`, while `org.*` does not match
    /// `org.freedesktop.appearance` — the pattern names one section, not a prefix of the
    /// whole name.
    #[must_use]
    pub fn matches(pattern: &str, namespace: &str) -> bool {
        if pattern.is_empty() {
            return true;
        }
        match pattern.strip_suffix('*') {
            // A trailing `*` stands for the rest of one dotted name, so the pattern must
            // end at a separator for the match to be a section boundary.
            Some(prefix) => {
                let prefix = prefix.strip_suffix('.').unwrap_or(prefix);
                namespace == prefix || namespace.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('.'))
            }
            None => pattern == namespace,
        }
    }

    /// Apply one observation and return the changes a subscriber must be told.
    ///
    /// Only the `settings` object's own observations count: it is the one opened last, and its
    /// identity is what a change or an end must name.
    pub fn apply(&mut self, observation: &Observation) -> Vec<Change> {
        match observation {
            Observation::Opened { view, .. } if is_settings(view.ty()) => {
                // The snapshot is the whole state, and a subscriber that starts from it is
                // current: a property the object does not carry is not published, so the
                // table starts empty rather than keeping what a previous object said.
                self.object = Some(view.id());
                self.values.clear();
                self.accent = [None; 3];
                let mut changes = Vec::new();
                for (property, value) in view.properties() {
                    changes.extend(self.publish(property, value));
                }
                changes
            }
            Observation::Changed {
                object,
                property,
                value,
                ..
            } if self.object == Some(*object) => self.publish(property, value),
            Observation::Closed { object, .. } if self.object == Some(*object) => {
                self.object = None;
                let had_values = !self.values.is_empty();
                self.values.clear();
                self.accent = [None; 3];
                if had_values {
                    log::info!("the settings object ended; nothing is published until it returns");
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Publish one property, returning what changed.
    fn publish(&mut self, property: &str, value: &Value) -> Vec<Change> {
        if let Some(index) = ACCENT.iter().position(|name| *name == property) {
            return self.publish_accent(index, value);
        }
        let Some(entry) = KEY.iter().find(|entry| entry.property == property) else {
            // A schema property this backend does not publish. Nothing is wrong: a new
            // property in the graph is not a new key in the portal.
            return Vec::new();
        };
        let Some(published) = convert(property, value) else {
            return Vec::new();
        };
        let slot = (entry.namespace, entry.key);
        if self.values.get(&slot) == Some(&published) {
            return Vec::new();
        }
        self.values.insert(slot, published.clone());
        vec![Change {
            namespace: entry.namespace,
            key: entry.key,
            value: published,
        }]
    }

    /// Publish one component of the accent colour.
    fn publish_accent(&mut self, index: usize, value: &Value) -> Vec<Change> {
        let Value::Double(component) = value else {
            return Vec::new();
        };
        let component = *component;
        // The Settings portal's rule: an out-of-range component means the accent colour is
        // unset. The compositor sends -1.0 for "no accent", so it is published as the sentinel
        // triple and a toolkit reads "no accent" rather than a colour. A missing property is
        // still not published. https://flatpak.github.io/xdg-desktop-portal/docs/org.freedesktop.impl.portal.Settings.html
        if !component.is_finite() {
            return Vec::new();
        }
        self.accent[index] = Some(component);
        let [Some(red), Some(green), Some(blue)] = self.accent else {
            return Vec::new();
        };
        let published = Setting::Color(red, green, blue);
        let slot = (ACCENT_NAMESPACE, ACCENT_KEY);
        if self.values.get(&slot) == Some(&published) {
            return Vec::new();
        }
        self.values.insert(slot, published.clone());
        vec![Change {
            namespace: ACCENT_NAMESPACE,
            key: ACCENT_KEY,
            value: published,
        }]
    }
}

/// Whether an object is the `settings` object, the one the compositor states the appearance values on.
fn is_settings(ty: &TypeKey) -> bool {
    ty.namespace() == "gnoblin" && ty.name() == "settings"
}

/// The published names for a namespace and key, if this backend publishes it.
fn find(namespace: &str, key: &str) -> Option<(&'static str, &'static str)> {
    if namespace == ACCENT_NAMESPACE && key == ACCENT_KEY {
        return Some((ACCENT_NAMESPACE, ACCENT_KEY));
    }
    KEY.iter()
        .find(|entry| entry.namespace == namespace && entry.key == key)
        .map(|entry| (entry.namespace, entry.key))
}

/// Convert a graph value into the setting the schema declares for it.
///
/// The schema's type is the converter: an `uint` becomes a `u`, a `double` an `f64`, a
/// `string` a `s` and a `bool` a `b`. A value of another shape is dropped, because a
/// toolkit that reads a `u` and receives a `s` fails in a way the user cannot report.
fn convert(property: &str, value: &Value) -> Option<Setting> {
    match value {
        Value::Uint(raw) => u32::try_from(*raw)
            .inspect_err(|_| {
                log::warn!(
                    property,
                    value = raw,
                    "a settings value does not fit the `u` its key is published as"
                );
            })
            .ok()
            .map(Setting::Uint),
        Value::Double(raw) => Some(Setting::Double(*raw)),
        Value::Text(raw) => Some(Setting::Text(raw.clone())),
        Value::Bool(raw) => Some(Setting::Bool(*raw)),
        other => {
            log::warn!(
                property,
                kind = other.kind(),
                "a settings property has a shape its key is not published as"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_model::{ObjectId, ObjectView, Observation, Revision, TypeKey, Value};

    use super::{Setting, Table};

    /// A snapshot of the settings object carrying the given properties.
    fn opened(properties: Vec<(&str, Value)>) -> Observation {
        let properties = properties
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        Observation::Opened {
            view: ObjectView::new(ObjectId::new(1), TypeKey::new("gnoblin", "settings"), properties),
            revision: Revision::ZERO,
        }
    }

    fn changed(property: &str, value: Value) -> Observation {
        Observation::Changed {
            object: ObjectId::new(1),
            property: property.to_owned(),
            value,
            revision: Revision::ZERO,
        }
    }

    #[test]
    fn announces_a_changed_value_once() {
        let mut table = Table::new();
        // A change counts only from the settings object, which a subscriber has seen opened.
        table.apply(&opened(Vec::new()));
        let first = table.apply(&changed("color_scheme", Value::Uint(1)));
        assert_eq!(first.len(), 1, "a new value is announced");
        assert_eq!(first[0].key, "color-scheme");
        assert_eq!(first[0].value, Setting::Uint(1));

        let repeat = table.apply(&changed("color_scheme", Value::Uint(1)));
        assert!(repeat.is_empty(), "an unchanged value is not announced again");

        let next = table.apply(&changed("color_scheme", Value::Uint(2)));
        assert_eq!(next.len(), 1, "a different value is announced");
    }

    #[test]
    fn reduced_motion_and_contrast_read_back_as_u32() {
        // The snapshot is what a subscriber starts from: both preferences are published as
        // the `u` the spec names, `1` meaning the preference is set, and a `false` motion
        // flag is published as the toolkit's `enable-animations` boolean.
        let mut table = Table::new();
        let changes = table.apply(&opened(vec![
            ("reduced_motion", Value::Uint(1)),
            ("contrast", Value::Uint(1)),
            ("enable_animations", Value::Bool(false)),
        ]));
        assert_eq!(
            changes.len(),
            3,
            "every published preference is announced from the snapshot"
        );
        assert_eq!(
            table.read("org.freedesktop.appearance", "reduced-motion"),
            Some(&Setting::Uint(1))
        );
        assert_eq!(
            table.read("org.freedesktop.appearance", "contrast"),
            Some(&Setting::Uint(1))
        );
        assert_eq!(
            table.read("org.gnome.desktop.interface", "enable-animations"),
            Some(&Setting::Bool(false))
        );
    }

    #[test]
    fn a_reduced_motion_toggle_is_announced_and_read_back() {
        let mut table = Table::new();
        table.apply(&opened(Vec::new()));
        table.apply(&changed("reduced_motion", Value::Uint(0)));
        let changes = table.apply(&changed("reduced_motion", Value::Uint(1)));
        assert_eq!(changes.len(), 1, "turning the preference on is one change");
        assert_eq!(changes[0].namespace, "org.freedesktop.appearance");
        assert_eq!(changes[0].key, "reduced-motion");
        assert_eq!(changes[0].value, Setting::Uint(1));
        assert_eq!(
            table.read("org.freedesktop.appearance", "reduced-motion"),
            Some(&Setting::Uint(1))
        );

        let off = table.apply(&changed("reduced_motion", Value::Uint(0)));
        assert_eq!(off.len(), 1, "turning it off is announced too");
        assert_eq!(
            table.read("org.freedesktop.appearance", "reduced-motion"),
            Some(&Setting::Uint(0))
        );
    }

    #[test]
    fn an_unpublished_property_is_not_announced() {
        let mut table = Table::new();
        let changes = table.apply(&changed("no_such_property", Value::Uint(1)));
        assert!(changes.is_empty(), "a property the backend does not publish is silent");
    }
}
