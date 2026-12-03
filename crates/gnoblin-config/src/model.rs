//! The shared shapes of the configuration document.
//!
//! These are the few types that both the generated code and the hand-written
//! engine have to name: how an enumerated setting is spelled, how a setting's value kind and default are described,
//! and the
//! `"inherit"` marker. Everything that only exists to describe the document
//! lives here so the generated module can import it and stay a list of
//! declarations.
//!
//! The generated module is `include!`d into `crate::generated` by `lib.rs`; the
//! types here are hand-written because the generator would otherwise have to
//! emit its own vocabulary, and a schema cannot describe how a schema is read.

use std::fmt;

/// A setting that accepts a value or the word `"inherit"`.
///
/// `"inherit"` is not a value the compositor applies: it clears an override so
/// the system preference shows through again. Keeping it in the type stops a
/// caller from treating "not set" and "clear the override" as the same thing,
/// which is the difference a reload of layered files makes visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inherit<T> {
    /// An explicit value.
    Value(T),
    /// Clear the override and follow the system setting.
    Inherit,
}

impl<T> Inherit<T> {
    /// The explicit value, or `None` when this clears the override.
    pub fn value(&self) -> Option<&T> {
        match self {
            Inherit::Value(value) => Some(value),
            Inherit::Inherit => None,
        }
    }
}

/// A setting whose values are a fixed set of names.
///
/// The generated enums implement this, so one reader parses any of them, reports
/// the accepted values and never sees a spelling that is not in the set.
pub trait SettingEnum: Copy + fmt::Debug + PartialEq + Eq {
    /// Every accepted spelling, in the order the reference lists them.
    fn variants() -> &'static [&'static str];

    /// The variant a current spelling names.
    fn from_text(text: &str) -> Option<Self>;

    /// The stored spelling of a variant.
    fn as_text(self) -> &'static str;

    /// This setting's identity, for the reference.
    fn spec() -> EnumSpec;
}

/// The identity and accepted spellings of one enumerated setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnumSpec {
    /// The Rust name of the enum, so a catalogue reader can match a
    /// [`Kind::Enum`] to its accepted spellings.
    pub name: &'static str,
    /// The document key the setting is normally stored under, or a descriptive
    /// label where several keys share the enum.
    pub setting: &'static str,
    /// Every accepted spelling.
    pub variants: &'static [&'static str],
}

impl EnumSpec {
    /// The accepted values, spelled for a reader.
    pub fn expected(&self) -> String {
        let mut expected = String::from("one of ");
        for (position, variant) in self.variants.iter().enumerate() {
            if position > 0 {
                expected.push_str(", ");
            }
            expected.push_str(variant);
        }
        expected
    }
}

/// The declared kind of a setting's value.
///
/// The catalogue carries this so a consumer that is not the validator (the
/// reference generator, `gnoblinctl`, a test) can describe a setting without
/// re-reading the schema, and so the defaults can be checked against the ranges
/// they are declared with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A boolean.
    Bool,
    /// An integer in a range.
    Int {
        /// The smallest accepted value.
        min: i64,
        /// The largest accepted value.
        max: i64,
    },
    /// A number in a range.
    Float {
        /// The smallest accepted value.
        min: f64,
        /// The largest accepted value.
        max: f64,
        /// Whether `max` itself is refused.
        exclusive_max: bool,
    },
    /// A string.
    Text {
        /// Whether an empty string is refused.
        nonempty: bool,
    },
    /// A name from an enumerated setting, by the enum's Rust name.
    Enum(&'static str),
    /// A list of names from an enumerated setting.
    EnumList(&'static str),
    /// A list of strings.
    TextList,
    /// A list of numbers, optionally of a fixed length.
    FloatList {
        /// The smallest accepted value.
        min: f64,
        /// The largest accepted value.
        max: f64,
        /// Whether `max` itself is refused.
        exclusive_max: bool,
        /// The required length, when it is fixed.
        length: Option<usize>,
    },
    /// A table, by the record's Rust name.
    Record(&'static str),
    /// A list of tables.
    RecordList(&'static str),
    /// A table keyed by device id.
    RecordMap(&'static str),
    /// A table whose keys are names from an enumerated setting.
    EnumBoolMap(&'static str),
}

/// The declared default of a setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Default {
    /// No default: the setting is unset unless the document sets it.
    None,
    /// A boolean default.
    Bool(bool),
    /// An integer default.
    Integer(i64),
    /// A number default.
    Float(f64),
    /// A string default.
    Text(&'static str),
    /// An enumerated default, by its spelling.
    Enum(&'static str),
    /// A list default.
    List(&'static [&'static str]),
}

/// What a collection of the document holds, for the KDL front end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    /// A list of scalars: a list of strings, numbers or names. One argument is a list of one.
    Scalars,
    /// A list of tables, in the order they were written.
    RecordList,
    /// A table of tables, by key.
    RecordMap,
}

/// One collection of the document: the path to it, with `*` for a map entry or a list item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// The path, such as `workspaces` or `input.tablets.*.pad-buttons`.
    pub path: &'static str,
    /// What it holds.
    pub kind: ShapeKind,
    /// For a list of tables: the field that the key of an item (`workspace "main" { ... }`) fills.
    pub key_field: Option<&'static str>,
    /// Whether that field is a whole number, so the key `1` of `pad-button 1 { ... }` is the number 1.
    pub key_integer: bool,
    /// Whether the collection also takes the word `"inherit"` in place of its items.
    pub inherit: bool,
}

/// One declared setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setting {
    /// The top-level section the setting is written under.
    pub section: &'static str,
    /// The key inside the section, or `*` for a section whose keys are values.
    pub key: &'static str,
    /// The Rust field the value lands in.
    pub field: &'static str,
    /// The declared kind.
    pub kind: Kind,
    /// The declared default.
    pub default: Default,
    /// The accepted values, spelled for a reader.
    pub accepted: &'static str,
    /// The release that added the setting.
    pub since: &'static str,
    /// Whether the running session may override the setting.
    pub overridable: bool,
    /// Whether the setting also accepts `"inherit"`.
    pub inherit: bool,
    /// Whether the setting must be present for its entry to be accepted.
    pub required: bool,
}
