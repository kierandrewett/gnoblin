//! The value a tree `set` carries on the wire, and the one table of its `value_kind` spellings.
//!
//! The schema has no unions, so an `op` and a `change` carry a value as a `value_kind` string beside one `value_*`
//! field per kind (`schema/tree/messages.toml`). [`ValueKind`] is the table of those spellings and [`WireValue`] is
//! the value with its kind, written into and taken out of either record. Both ends of the tree socket go through
//! them (the compositor's tree host and the client's tree link), so a kind is spelled in one place and a new kind is
//! a compile error at every `match` that does not handle it.

use std::fmt;

use crate::generated::tree::{change, effect, op};

/// The kind of a tree value: one per `value_kind` spelling the wire carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// `bool`.
    Bool,
    /// `int`.
    Int,
    /// `uint`.
    Uint,
    /// `double`.
    Double,
    /// `text`.
    Text,
    /// `node`.
    Node,
    /// `list_double`.
    ListDouble,
    /// `list_text`.
    ListText,
    /// `list_effect`.
    ListEffect,
    /// `bytes`.
    Bytes,
}

impl ValueKind {
    /// Every kind, in the schema's order.
    pub const ALL: [Self; 10] = [
        Self::Bool,
        Self::Int,
        Self::Uint,
        Self::Double,
        Self::Text,
        Self::Node,
        Self::ListDouble,
        Self::ListText,
        Self::ListEffect,
        Self::Bytes,
    ];

    /// The kind's `value_kind` spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Uint => "uint",
            Self::Double => "double",
            Self::Text => "text",
            Self::Node => "node",
            Self::ListDouble => "list_double",
            Self::ListText => "list_text",
            Self::ListEffect => "list_effect",
            Self::Bytes => "bytes",
        }
    }

    /// The kind `value_kind` spells, or `None` for a spelling the table does not have.
    #[must_use]
    pub fn from_wire(value_kind: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value_kind)
    }
}

impl fmt::Display for ValueKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A tree value as the wire carries it: its kind and the one `value_*` field that kind reads.
#[derive(Clone, Debug, PartialEq)]
pub enum WireValue {
    /// `value_bool`.
    Bool(bool),
    /// `value_int`.
    Int(i64),
    /// `value_uint`.
    Uint(u64),
    /// `value_double`.
    Double(f64),
    /// `value_text`.
    Text(String),
    /// `value_node`: a node id, `0` for nil.
    Node(u64),
    /// `value_list`.
    ListDouble(Vec<f64>),
    /// `value_texts`.
    ListText(Vec<String>),
    /// `value_effects`.
    ListEffect(Vec<effect::Properties>),
    /// `value_bytes`.
    Bytes(Vec<u8>),
}

/// A `value_kind` the table does not have, as the record spelled it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownValueKind(pub String);

impl fmt::Display for UnknownValueKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "a tree value of kind {} is not one the wire defines", self.0)
    }
}

impl std::error::Error for UnknownValueKind {}

impl WireValue {
    /// The value's kind.
    #[must_use]
    pub const fn kind(&self) -> ValueKind {
        match self {
            Self::Bool(_) => ValueKind::Bool,
            Self::Int(_) => ValueKind::Int,
            Self::Uint(_) => ValueKind::Uint,
            Self::Double(_) => ValueKind::Double,
            Self::Text(_) => ValueKind::Text,
            Self::Node(_) => ValueKind::Node,
            Self::ListDouble(_) => ValueKind::ListDouble,
            Self::ListText(_) => ValueKind::ListText,
            Self::ListEffect(_) => ValueKind::ListEffect,
            Self::Bytes(_) => ValueKind::Bytes,
        }
    }

    /// Writes the value into `record`: its `value_kind` and the field that kind reads. The other `value_*` fields are
    /// left as they are.
    pub fn write_to(self, record: &mut impl ValueRecord) {
        let slots = record.slots();
        self.kind().as_str().clone_into(slots.kind);
        match self {
            Self::Bool(value) => *slots.bool = value,
            Self::Int(value) => *slots.int = value,
            Self::Uint(value) => *slots.uint = value,
            Self::Double(value) => *slots.double = value,
            Self::Text(value) => *slots.text = value,
            Self::Node(value) => *slots.node = value,
            Self::ListDouble(value) => *slots.list = value,
            Self::ListText(value) => *slots.texts = value,
            Self::ListEffect(value) => *slots.effects = value,
            Self::Bytes(value) => *slots.bytes = value,
        }
    }

    /// Takes the value `record` carries out of it: the field its `value_kind` names, which is left empty.
    ///
    /// # Errors
    ///
    /// [`UnknownValueKind`] when `value_kind` is not a spelling the table has; `record` is then unchanged.
    pub fn take_from(record: &mut impl ValueRecord) -> Result<Self, UnknownValueKind> {
        let slots = record.slots();
        let Some(kind) = ValueKind::from_wire(slots.kind) else {
            return Err(UnknownValueKind(slots.kind.clone()));
        };
        Ok(match kind {
            ValueKind::Bool => Self::Bool(*slots.bool),
            ValueKind::Int => Self::Int(*slots.int),
            ValueKind::Uint => Self::Uint(*slots.uint),
            ValueKind::Double => Self::Double(*slots.double),
            ValueKind::Text => Self::Text(std::mem::take(slots.text)),
            ValueKind::Node => Self::Node(*slots.node),
            ValueKind::ListDouble => Self::ListDouble(std::mem::take(slots.list)),
            ValueKind::ListText => Self::ListText(std::mem::take(slots.texts)),
            ValueKind::ListEffect => Self::ListEffect(std::mem::take(slots.effects)),
            ValueKind::Bytes => Self::Bytes(std::mem::take(slots.bytes)),
        })
    }
}

/// The `value_*` fields of one record, borrowed for [`WireValue::write_to`] and [`WireValue::take_from`].
pub struct ValueSlots<'a> {
    kind: &'a mut String,
    bool: &'a mut bool,
    int: &'a mut i64,
    uint: &'a mut u64,
    double: &'a mut f64,
    text: &'a mut String,
    node: &'a mut u64,
    list: &'a mut Vec<f64>,
    texts: &'a mut Vec<String>,
    effects: &'a mut Vec<effect::Properties>,
    bytes: &'a mut Vec<u8>,
}

/// A wire record that carries a tree value: an `op` (a `set` the plugin sends) and a `change` (a `set` the compositor
/// publishes, and each property of a snapshot node). Sealed: the records are the schema's.
pub trait ValueRecord: sealed::Sealed {
    /// The record's `value_*` fields.
    fn slots(&mut self) -> ValueSlots<'_>;
}

mod sealed {
    pub trait Sealed {}
}

macro_rules! value_record {
    ($record:ty) => {
        impl sealed::Sealed for $record {}

        impl ValueRecord for $record {
            fn slots(&mut self) -> ValueSlots<'_> {
                ValueSlots {
                    kind: &mut self.value_kind,
                    bool: &mut self.value_bool,
                    int: &mut self.value_int,
                    uint: &mut self.value_uint,
                    double: &mut self.value_double,
                    text: &mut self.value_text,
                    node: &mut self.value_node,
                    list: &mut self.value_list,
                    texts: &mut self.value_texts,
                    effects: &mut self.value_effects,
                    bytes: &mut self.value_bytes,
                }
            }
        }
    };
}

value_record!(op::Properties);
value_record!(change::Properties);

#[cfg(test)]
mod tests {
    use super::{ValueKind, WireValue};
    use crate::generated::tree::{change, effect, op};

    fn every_value() -> Vec<WireValue> {
        vec![
            WireValue::Bool(true),
            WireValue::Int(-3),
            WireValue::Uint(7),
            WireValue::Double(0.5),
            WireValue::Text("title".to_owned()),
            WireValue::Node(42),
            WireValue::ListDouble(vec![1.0, 2.0, 3.0]),
            WireValue::ListText(vec!["a".to_owned(), "b".to_owned()]),
            WireValue::ListEffect(vec![effect::Properties {
                kind: "blur".to_owned(),
                ..Default::default()
            }]),
            WireValue::Bytes(vec![1, 2, 3]),
        ]
    }

    #[test]
    fn every_kind_reads_back_from_its_spelling() {
        for kind in ValueKind::ALL {
            assert_eq!(ValueKind::from_wire(kind.as_str()), Some(kind));
        }
        assert_eq!(ValueKind::from_wire("list"), None);
    }

    #[test]
    fn the_spellings_are_the_ones_the_schema_documents() {
        let spelled: Vec<&str> = ValueKind::ALL.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(
            spelled,
            [
                "bool",
                "int",
                "uint",
                "double",
                "text",
                "node",
                "list_double",
                "list_text",
                "list_effect",
                "bytes"
            ]
        );
    }

    #[test]
    fn a_value_survives_an_op_and_a_change() {
        let values = every_value();
        assert_eq!(
            values.iter().map(WireValue::kind).collect::<Vec<_>>(),
            ValueKind::ALL,
            "one value per kind, in order"
        );
        for value in values {
            let mut sent = op::Properties::default();
            value.clone().write_to(&mut sent);
            assert_eq!(sent.value_kind, value.kind().as_str());
            assert_eq!(WireValue::take_from(&mut sent).as_ref(), Ok(&value));

            let mut published = change::Properties::default();
            value.clone().write_to(&mut published);
            assert_eq!(WireValue::take_from(&mut published), Ok(value));
        }
    }

    #[test]
    fn an_unknown_kind_is_named_and_leaves_the_record_alone() {
        let mut record = op::Properties {
            value_kind: "matrix".to_owned(),
            value_text: "kept".to_owned(),
            ..Default::default()
        };
        let refused = WireValue::take_from(&mut record).expect_err("matrix is no kind");
        assert_eq!(refused.0, "matrix");
        assert_eq!(record.value_text, "kept");
    }
}
