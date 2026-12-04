//! The compositor settings a configuration observer sets by key: the one table of every key, the kind of value it takes,
//! the value the compositor has before an observer sets it, and how the value is spelled when it crosses the C ABI.
//!
//! The configuration observer (`PROVIDER_CONFIG`) turns an accepted document into `setting_set(key, value)` calls. The
//! keys and values are strings, numbers and bytes on the ABI, because no Rust type crosses it; this module is who owns
//! that vocabulary. std's observer fills an [`ObserverSettings`] from the document (that mapping is std's policy) and
//! sends each key through [`ObserverSettings::encode`]; the compositor reads each call back with [`SettingKey::decode`]
//! (the mechanism each value drives is the compositor's). Both ends use the rows of [`KEYS`], so a key one side knows and
//! the other does not cannot be written, and a new setting is one row here plus what it does in the compositor.
//!
//! The defaults are the ones a session has before an observer sets anything: [`ObserverSettings::DEFAULT`]. The
//! check-alive timeout ([`CHECK_ALIVE_TIMEOUT_MS`]) and the colour matrix layout ([`COLOUR_MATRIX_BYTES`],
//! [`encode_colour_matrix`], [`decode_colour_matrix`]) are stated here and nowhere else.
//!
//! # Failure modes first
//!
//! 1. **A key the compositor does not have.** [`key`] answers [`None`], which the compositor refuses as
//!    [`SettingError::UnknownKey`]; a key std sends is a row of [`KEYS`], so std cannot send one.
//! 2. **A value of the wrong kind.** [`SettingError::WrongType`] names the kind the key takes.
//! 3. **A value of the right kind the key cannot hold** (a name that is no focus mode, a colour matrix that is not 80
//!    bytes, a non-finite zoom). [`SettingError::Refused`] says why, and the settings are left as they were.
//!
//! The round trip of every row is `every_key_reads_back_what_it_wrote`.

use std::borrow::Cow;

use gnoblin_wm_api::{DragConstraint, FocusMode, NewWindowFocus, WmOptions};

use crate::{TitlebarAction, VisualBellType};

/// How long a client may take to answer a ping before the compositor offers to close it, in milliseconds, when nothing
/// says otherwise. It is the configuration reference's own default for `window-management.check-alive-timeout`.
pub const CHECK_ALIVE_TIMEOUT_MS: u64 = 5000;

/// A colour transform: four rows (red, green, blue, alpha out) of five cells (red, green, blue, alpha in, and an offset).
pub type ColourMatrix = [[f32; 5]; 4];

/// The size of a colour matrix on the ABI: its twenty cells as little-endian `f32`, row by row.
pub const COLOUR_MATRIX_BYTES: usize = 4 * 5 * 4;

/// A value as `setting_set` carries it: the kinds a `GnoblinValue` holds.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingValue {
    /// A boolean.
    Bool(bool),
    /// A signed integer.
    Int(i64),
    /// An unsigned integer.
    Uint(u64),
    /// A double.
    Double(f64),
    /// Text.
    Text(Cow<'static, str>),
    /// Bytes.
    Bytes(Vec<u8>),
}

impl SettingValue {
    /// The kind of value this is.
    #[must_use]
    pub const fn kind(&self) -> SettingValueKind {
        match self {
            Self::Bool(_) => SettingValueKind::Bool,
            Self::Int(_) => SettingValueKind::Int,
            Self::Uint(_) => SettingValueKind::Uint,
            Self::Double(_) => SettingValueKind::Double,
            Self::Text(_) => SettingValueKind::Text,
            Self::Bytes(_) => SettingValueKind::Bytes,
        }
    }
}

/// The kind of a [`SettingValue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingValueKind {
    /// [`SettingValue::Bool`].
    Bool,
    /// [`SettingValue::Int`].
    Int,
    /// [`SettingValue::Uint`]; a key of this kind also takes a [`SettingValue::Int`] that is not negative.
    Uint,
    /// [`SettingValue::Double`]; a key of this kind also takes either integer.
    Double,
    /// [`SettingValue::Text`].
    Text,
    /// [`SettingValue::Bytes`].
    Bytes,
}

/// Why a setting was not set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingError {
    /// No such key.
    UnknownKey,
    /// The value is not of the kind the key takes.
    WrongType(&'static str),
    /// The value is of the right kind and the key cannot hold it.
    Refused(String),
}

impl std::fmt::Display for SettingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKey => formatter.write_str("no such setting"),
            Self::WrongType(wanted) => write!(formatter, "the setting takes {wanted}"),
            Self::Refused(why) => formatter.write_str(why),
        }
    }
}

impl std::error::Error for SettingError {}

/// Which part of the compositor a key drives. The window management keys are applied as one set; every other group is
/// one compositor setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingGroup {
    /// The window management options, the titlebar gestures and the check-alive timeout.
    WindowManagement,
    /// The magnifier's factor.
    Zoom,
    /// The colour filter every output is drawn through.
    ColourFilter,
    /// Where a rung bell flashes.
    BellFlash,
    /// How long the compositor's own window motion takes.
    Motion,
}

/// Every setting an observer sets, typed: what the keys of [`KEYS`] say together.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObserverSettings {
    /// `wm.edge_tiling` to `wm.auto_raise_delay`.
    pub wm: WmOptions,
    /// `wm.check_alive_timeout`, in milliseconds; zero stops the pings.
    pub check_alive_timeout_ms: u64,
    /// `wm.titlebar.double_click`.
    pub titlebar_double_click: TitlebarAction,
    /// `wm.titlebar.middle_click`.
    pub titlebar_middle_click: TitlebarAction,
    /// `wm.titlebar.right_click`.
    pub titlebar_right_click: TitlebarAction,
    /// `a11y.zoom`: the magnifier's factor; at most 1 is no magnifier.
    pub zoom: f64,
    /// `a11y.filter`: the colour transform, or [`None`] for colours left alone.
    pub colour_filter: Option<ColourMatrix>,
    /// `bell.flash`: where a rung bell flashes, or [`None`] for nowhere.
    pub bell_flash: Option<VisualBellType>,
    /// `motion.map_fade_ms`: how long a mapping window fades in.
    pub map_fade_ms: u32,
    /// `motion.unmap_fade_ms`: how long an unmapping window fades out.
    pub unmap_fade_ms: u32,
    /// `motion.retarget_ms`: how long a placement or move takes to reach its target.
    pub retarget_ms: u32,
}

impl ObserverSettings {
    /// What the compositor has before an observer sets anything: the configuration reference's window management,
    /// titlebar and check-alive defaults, no magnifier, no colour filter, no bell flash and instant motion.
    pub const DEFAULT: Self = Self {
        wm: WmOptions::DEFAULT,
        check_alive_timeout_ms: CHECK_ALIVE_TIMEOUT_MS,
        titlebar_double_click: TitlebarAction::ToggleMaximize,
        titlebar_middle_click: TitlebarAction::Lower,
        titlebar_right_click: TitlebarAction::Menu,
        zoom: 1.0,
        colour_filter: None,
        bell_flash: None,
        map_fade_ms: 0,
        unmap_fade_ms: 0,
        retarget_ms: 0,
    };

    /// Every key and its value, in the order of [`KEYS`].
    pub fn encode(&self) -> impl Iterator<Item = (&'static str, SettingValue)> + '_ {
        KEYS.iter().map(move |key| (key.name, (key.encode)(self)))
    }

    /// The keys of `group` and their values, in the order of [`KEYS`].
    pub fn encode_group(&self, group: SettingGroup) -> impl Iterator<Item = (&'static str, SettingValue)> + '_ {
        KEYS.iter()
            .filter(move |key| key.group == group)
            .map(move |key| (key.name, (key.encode)(self)))
    }

    /// Sets the key `name` to `value`, and answers its row. The settings are unchanged on an error.
    ///
    /// # Errors
    ///
    /// [`SettingError::UnknownKey`] for a name no row has, and the row's own refusals.
    pub fn set(&mut self, name: &str, value: &SettingValue) -> Result<&'static SettingKey, SettingError> {
        let row = key(name).ok_or(SettingError::UnknownKey)?;
        row.decode(self, value)?;
        Ok(row)
    }
}

impl Default for ObserverSettings {
    /// [`ObserverSettings::DEFAULT`].
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// One row of [`KEYS`]: a key, the kind of value it is written with, what it drives, and its encoding.
pub struct SettingKey {
    /// The key `setting_set` is called with.
    pub name: &'static str,
    /// The kind [`Self::encode`] writes.
    pub kind: SettingValueKind,
    /// What the key drives in the compositor.
    pub group: SettingGroup,
    /// The key's value in a set of settings, as it crosses the ABI.
    encode: fn(&ObserverSettings) -> SettingValue,
    /// Reads a value of the key into a set of settings.
    decode: fn(&mut ObserverSettings, &SettingValue) -> Result<(), SettingError>,
}

impl SettingKey {
    /// The key's value in `settings`, as it crosses the ABI.
    #[must_use]
    pub fn encode(&self, settings: &ObserverSettings) -> SettingValue {
        (self.encode)(settings)
    }

    /// Reads `value` into `settings`. `settings` is unchanged on an error.
    ///
    /// # Errors
    ///
    /// [`SettingError::WrongType`] for a value of another kind, [`SettingError::Refused`] for one the key cannot hold.
    pub fn decode(&self, settings: &mut ObserverSettings, value: &SettingValue) -> Result<(), SettingError> {
        (self.decode)(settings, value)
    }
}

impl std::fmt::Debug for SettingKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingKey")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("group", &self.group)
            .finish_non_exhaustive()
    }
}

/// The row of the key `name`.
#[must_use]
pub fn key(name: &str) -> Option<&'static SettingKey> {
    KEYS.iter().find(|key| key.name == name)
}

/// Every key an observer sets, in the order std sends them.
pub static KEYS: &[SettingKey] = &[
    SettingKey {
        name: "wm.edge_tiling",
        kind: SettingValueKind::Bool,
        group: SettingGroup::WindowManagement,
        encode: |settings| SettingValue::Bool(settings.wm.edge_tiling),
        decode: |settings, value| boolean(value).map(|on| settings.wm.edge_tiling = on),
    },
    SettingKey {
        name: "wm.drag_constraint",
        kind: SettingValueKind::Text,
        group: SettingGroup::WindowManagement,
        encode: |settings| text_of(settings.wm.drag_constraint.name()),
        decode: |settings, value| {
            named(value, DragConstraint::from_name, "drag constraint").map(|named| settings.wm.drag_constraint = named)
        },
    },
    SettingKey {
        name: "wm.new_window_focus",
        kind: SettingValueKind::Text,
        group: SettingGroup::WindowManagement,
        encode: |settings| text_of(settings.wm.new_window_focus.name()),
        decode: |settings, value| {
            named(value, NewWindowFocus::from_name, "new window focus")
                .map(|named| settings.wm.new_window_focus = named)
        },
    },
    SettingKey {
        name: "wm.focus_mode",
        kind: SettingValueKind::Text,
        group: SettingGroup::WindowManagement,
        encode: |settings| text_of(settings.wm.focus_mode.name()),
        decode: |settings, value| {
            named(value, FocusMode::from_name, "focus mode").map(|named| settings.wm.focus_mode = named)
        },
    },
    SettingKey {
        name: "wm.focus_change_on_pointer_rest",
        kind: SettingValueKind::Bool,
        group: SettingGroup::WindowManagement,
        encode: |settings| SettingValue::Bool(settings.wm.focus_change_on_pointer_rest),
        decode: |settings, value| boolean(value).map(|on| settings.wm.focus_change_on_pointer_rest = on),
    },
    SettingKey {
        name: "wm.raise_on_click",
        kind: SettingValueKind::Bool,
        group: SettingGroup::WindowManagement,
        encode: |settings| SettingValue::Bool(settings.wm.raise_on_click),
        decode: |settings, value| boolean(value).map(|on| settings.wm.raise_on_click = on),
    },
    SettingKey {
        name: "wm.auto_raise",
        kind: SettingValueKind::Bool,
        group: SettingGroup::WindowManagement,
        encode: |settings| SettingValue::Bool(settings.wm.auto_raise),
        decode: |settings, value| boolean(value).map(|on| settings.wm.auto_raise = on),
    },
    SettingKey {
        name: "wm.auto_raise_delay",
        kind: SettingValueKind::Uint,
        group: SettingGroup::WindowManagement,
        encode: |settings| SettingValue::Uint(settings.wm.auto_raise_delay),
        decode: |settings, value| unsigned(value).map(|ms| settings.wm.auto_raise_delay = ms),
    },
    SettingKey {
        name: "wm.check_alive_timeout",
        kind: SettingValueKind::Uint,
        group: SettingGroup::WindowManagement,
        encode: |settings| SettingValue::Uint(settings.check_alive_timeout_ms),
        decode: |settings, value| unsigned(value).map(|ms| settings.check_alive_timeout_ms = ms),
    },
    SettingKey {
        name: "wm.titlebar.double_click",
        kind: SettingValueKind::Text,
        group: SettingGroup::WindowManagement,
        encode: |settings| text_of(settings.titlebar_double_click.as_str()),
        decode: |settings, value| titlebar_action(value).map(|action| settings.titlebar_double_click = action),
    },
    SettingKey {
        name: "wm.titlebar.middle_click",
        kind: SettingValueKind::Text,
        group: SettingGroup::WindowManagement,
        encode: |settings| text_of(settings.titlebar_middle_click.as_str()),
        decode: |settings, value| titlebar_action(value).map(|action| settings.titlebar_middle_click = action),
    },
    SettingKey {
        name: "wm.titlebar.right_click",
        kind: SettingValueKind::Text,
        group: SettingGroup::WindowManagement,
        encode: |settings| text_of(settings.titlebar_right_click.as_str()),
        decode: |settings, value| titlebar_action(value).map(|action| settings.titlebar_right_click = action),
    },
    SettingKey {
        name: "a11y.zoom",
        kind: SettingValueKind::Double,
        group: SettingGroup::Zoom,
        encode: |settings| SettingValue::Double(settings.zoom),
        decode: |settings, value| {
            let zoom = number(value)?;
            if !zoom.is_finite() {
                return Err(SettingError::Refused("the zoom is not a number".to_owned()));
            }
            settings.zoom = zoom;
            Ok(())
        },
    },
    SettingKey {
        name: "a11y.filter",
        kind: SettingValueKind::Bytes,
        group: SettingGroup::ColourFilter,
        encode: |settings| {
            SettingValue::Bytes(
                settings
                    .colour_filter
                    .as_ref()
                    .map_or_else(Vec::new, encode_colour_matrix),
            )
        },
        decode: |settings, value| {
            let SettingValue::Bytes(bytes) = value else {
                return Err(SettingError::WrongType("bytes"));
            };
            decode_colour_matrix(bytes).map(|matrix| settings.colour_filter = matrix)
        },
    },
    SettingKey {
        name: "bell.flash",
        kind: SettingValueKind::Text,
        group: SettingGroup::BellFlash,
        encode: |settings| {
            text_of(match settings.bell_flash {
                None => "off",
                Some(VisualBellType::FrameFlash) => "frame",
                Some(VisualBellType::FullscreenFlash) => "fullscreen",
            })
        },
        decode: |settings, value| {
            settings.bell_flash = match text(value)? {
                "off" => None,
                "frame" => Some(VisualBellType::FrameFlash),
                "fullscreen" => Some(VisualBellType::FullscreenFlash),
                other => {
                    return Err(SettingError::Refused(format!(
                        "`{other}` is not off, frame or fullscreen"
                    )));
                }
            };
            Ok(())
        },
    },
    SettingKey {
        name: "motion.map_fade_ms",
        kind: SettingValueKind::Uint,
        group: SettingGroup::Motion,
        encode: |settings| SettingValue::Uint(u64::from(settings.map_fade_ms)),
        decode: |settings, value| motion_ms(value).map(|ms| settings.map_fade_ms = ms),
    },
    SettingKey {
        name: "motion.unmap_fade_ms",
        kind: SettingValueKind::Uint,
        group: SettingGroup::Motion,
        encode: |settings| SettingValue::Uint(u64::from(settings.unmap_fade_ms)),
        decode: |settings, value| motion_ms(value).map(|ms| settings.unmap_fade_ms = ms),
    },
    SettingKey {
        name: "motion.retarget_ms",
        kind: SettingValueKind::Uint,
        group: SettingGroup::Motion,
        encode: |settings| SettingValue::Uint(u64::from(settings.retarget_ms)),
        decode: |settings, value| motion_ms(value).map(|ms| settings.retarget_ms = ms),
    },
];

/// A colour matrix as it crosses the ABI: [`COLOUR_MATRIX_BYTES`] bytes, the cells row by row as little-endian `f32`.
#[must_use]
pub fn encode_colour_matrix(matrix: &ColourMatrix) -> Vec<u8> {
    matrix.iter().flatten().flat_map(|cell| cell.to_le_bytes()).collect()
}

/// The colour matrix `bytes` holds, or [`None`] for no bytes, which is no filter.
///
/// # Errors
///
/// [`SettingError::Refused`] for a length other than zero or [`COLOUR_MATRIX_BYTES`], and for a cell that is not a
/// finite number.
pub fn decode_colour_matrix(bytes: &[u8]) -> Result<Option<ColourMatrix>, SettingError> {
    match bytes.len() {
        0 => Ok(None),
        COLOUR_MATRIX_BYTES => {
            let mut rows = [[0.0f32; 5]; 4];
            for (index, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
                let cell = f32::from_le_bytes(*chunk);
                if !cell.is_finite() {
                    return Err(SettingError::Refused("a colour matrix cell is not a number".to_owned()));
                }
                rows[index / 5][index % 5] = cell;
            }
            Ok(Some(rows))
        }
        other => Err(SettingError::Refused(format!(
            "a colour matrix is {COLOUR_MATRIX_BYTES} bytes (4 by 5 floats), not {other}"
        ))),
    }
}

/// A name as text that lives as long as the program.
const fn text_of(name: &'static str) -> SettingValue {
    SettingValue::Text(Cow::Borrowed(name))
}

fn boolean(value: &SettingValue) -> Result<bool, SettingError> {
    match value {
        SettingValue::Bool(flag) => Ok(*flag),
        _ => Err(SettingError::WrongType("a boolean")),
    }
}

fn text(value: &SettingValue) -> Result<&str, SettingError> {
    match value {
        SettingValue::Text(text) => Ok(text),
        _ => Err(SettingError::WrongType("text")),
    }
}

fn unsigned(value: &SettingValue) -> Result<u64, SettingError> {
    match value {
        SettingValue::Uint(number) => Ok(*number),
        SettingValue::Int(number) => {
            u64::try_from(*number).map_err(|_| SettingError::Refused("the setting is not negative".to_owned()))
        }
        _ => Err(SettingError::WrongType("an unsigned integer")),
    }
}

fn number(value: &SettingValue) -> Result<f64, SettingError> {
    match value {
        SettingValue::Double(number) => Ok(*number),
        SettingValue::Int(number) => Ok(*number as f64),
        SettingValue::Uint(number) => Ok(*number as f64),
        _ => Err(SettingError::WrongType("a number")),
    }
}

fn named<T>(value: &SettingValue, parse: impl Fn(&str) -> Option<T>, what: &str) -> Result<T, SettingError> {
    let name = text(value)?;
    parse(name).ok_or_else(|| SettingError::Refused(format!("`{name}` is not a {what}")))
}

fn titlebar_action(value: &SettingValue) -> Result<TitlebarAction, SettingError> {
    named(value, TitlebarAction::parse, "titlebar action")
}

fn motion_ms(value: &SettingValue) -> Result<u32, SettingError> {
    u32::try_from(unsigned(value)?)
        .map_err(|_| SettingError::Refused("a motion length is a number of milliseconds a u32 holds".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A set of settings where every value differs from [`ObserverSettings::DEFAULT`].
    fn every_value_changed() -> ObserverSettings {
        let mut matrix = [[0.0f32; 5]; 4];
        for (index, cell) in matrix.iter_mut().flatten().enumerate() {
            *cell = index as f32 - 7.5;
        }
        ObserverSettings {
            wm: WmOptions {
                edge_tiling: false,
                drag_constraint: DragConstraint::MinimumStrip,
                new_window_focus: NewWindowFocus::Allow,
                focus_mode: FocusMode::HoverStrict,
                focus_change_on_pointer_rest: true,
                raise_on_click: false,
                auto_raise: true,
                auto_raise_delay: 750,
            },
            check_alive_timeout_ms: 1500,
            titlebar_double_click: TitlebarAction::Minimize,
            titlebar_middle_click: TitlebarAction::Menu,
            titlebar_right_click: TitlebarAction::Lower,
            zoom: 3.5,
            colour_filter: Some(matrix),
            bell_flash: Some(VisualBellType::FrameFlash),
            map_fade_ms: 120,
            unmap_fade_ms: 80,
            retarget_ms: 250,
        }
    }

    #[test]
    fn every_key_reads_back_what_it_wrote() {
        let written = every_value_changed();
        let mut read = ObserverSettings::DEFAULT;
        for (name, value) in written.encode() {
            let row = read.set(name, &value).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(value.kind(), row.kind, "{name} is written with the kind its row says");
            assert_eq!(row.encode(&read), value, "{name} reads back as it was written");
        }
        assert_eq!(read, written, "every field of the settings is some key's");
        // The defaults round-trip too, so a session that sets every key to its default has the defaults.
        let mut back = written;
        for (name, value) in ObserverSettings::DEFAULT.encode() {
            back.set(name, &value).unwrap_or_else(|error| panic!("{name}: {error}"));
        }
        assert_eq!(back, ObserverSettings::DEFAULT);
    }

    #[test]
    fn every_key_is_one_row_and_every_change_is_some_key() {
        for (index, row) in KEYS.iter().enumerate() {
            assert!(
                KEYS[index + 1..].iter().all(|other| other.name != row.name),
                "{} is one row",
                row.name
            );
        }
        // A row whose decode wrote another field would leave the field it names at the default.
        let written = every_value_changed();
        for row in KEYS {
            let mut only = ObserverSettings::DEFAULT;
            row.decode(&mut only, &row.encode(&written))
                .expect("the row reads its own value");
            assert_ne!(only, ObserverSettings::DEFAULT, "{} changes its field", row.name);
            assert_eq!(row.encode(&only), row.encode(&written), "{}", row.name);
        }
    }

    #[test]
    fn an_unknown_key_a_wrong_kind_and_a_refused_value_leave_the_settings_alone() {
        let mut settings = ObserverSettings::DEFAULT;
        assert_eq!(
            settings.set("nope", &SettingValue::Bool(true)).map(|row| row.name),
            Err(SettingError::UnknownKey)
        );
        assert_eq!(
            settings
                .set("wm.edge_tiling", &SettingValue::Uint(1))
                .map(|row| row.name),
            Err(SettingError::WrongType("a boolean"))
        );
        assert_eq!(
            settings
                .set("wm.focus_mode", &SettingValue::Text("sloppy".into()))
                .map(|row| row.name),
            Err(SettingError::Refused("`sloppy` is not a focus mode".to_owned()))
        );
        assert_eq!(
            settings
                .set("a11y.zoom", &SettingValue::Double(f64::NAN))
                .map(|row| row.name),
            Err(SettingError::Refused("the zoom is not a number".to_owned()))
        );
        assert_eq!(
            settings
                .set("motion.retarget_ms", &SettingValue::Uint(u64::from(u32::MAX) + 1))
                .map(|row| row.name),
            Err(SettingError::Refused(
                "a motion length is a number of milliseconds a u32 holds".to_owned()
            ))
        );
        assert_eq!(settings, ObserverSettings::DEFAULT);
    }

    #[test]
    fn a_colour_matrix_is_eighty_bytes_or_none() {
        let matrix = every_value_changed().colour_filter.expect("a matrix");
        let bytes = encode_colour_matrix(&matrix);
        assert_eq!(bytes.len(), COLOUR_MATRIX_BYTES);
        assert_eq!(COLOUR_MATRIX_BYTES, 80);
        assert_eq!(
            bytes[..4],
            matrix[0][0].to_le_bytes(),
            "the first cell leads, little-endian"
        );
        assert_eq!(decode_colour_matrix(&bytes), Ok(Some(matrix)));
        assert_eq!(decode_colour_matrix(&[]), Ok(None));
        assert_eq!(
            decode_colour_matrix(&[0; 12]),
            Err(SettingError::Refused(
                "a colour matrix is 80 bytes (4 by 5 floats), not 12".to_owned()
            ))
        );
        let mut not_a_number = bytes;
        not_a_number[..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(
            decode_colour_matrix(&not_a_number),
            Err(SettingError::Refused("a colour matrix cell is not a number".to_owned()))
        );
    }

    #[test]
    fn integers_are_taken_where_a_number_or_an_unsigned_one_is_meant() {
        let mut settings = ObserverSettings::DEFAULT;
        settings
            .set("a11y.zoom", &SettingValue::Int(2))
            .expect("an integer zoom");
        settings
            .set("wm.auto_raise_delay", &SettingValue::Int(300))
            .expect("a non-negative integer delay");
        assert_eq!((settings.zoom, settings.wm.auto_raise_delay), (2.0, 300));
        assert_eq!(
            settings
                .set("wm.auto_raise_delay", &SettingValue::Int(-1))
                .map(|row| row.name),
            Err(SettingError::Refused("the setting is not negative".to_owned()))
        );
    }
}
