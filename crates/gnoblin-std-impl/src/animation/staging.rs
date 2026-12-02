//! The values a transition stages: what a transition's callback does to the tree is held as these until the transition commits.
//!
//! This is the vocabulary of `data/js/gnoblin-std/transition/staging.ts`: a property's value ([`Prop`]), a write held by `(node, key)`
//! ([`Staged`]) with the curve it plays along when it has one of its own ([`Curve`]), and the check a staged write gets before it is
//! held ([`check`]). Where the writes are held, and which generation holds them, is the transaction's (`transaction.rs`).

use gnoblin_core::host::{Host, NodeId, Value};
use gnoblin_object::ErrorCode;

use crate::error::{Fail, Res};

/// A value as it goes to the tree.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Prop {
    Number(f64),
    Bool(bool),
    Triple([f64; 3]),
    Text(String),
    Node(u64),
}

impl Prop {
    pub(crate) fn to_value(&self) -> Value {
        match self {
            Prop::Number(number) => Value::Double(*number),
            Prop::Bool(flag) => Value::Bool(*flag),
            Prop::Triple(list) => Value::List(list.to_vec()),
            Prop::Text(text) => Value::Text(text.clone()),
            Prop::Node(node) => Value::Node(NodeId(*node)),
        }
    }

    pub(crate) fn from_value(value: &Value) -> Option<Prop> {
        Some(match value {
            Value::Bool(flag) => Prop::Bool(*flag),
            Value::Int(_) | Value::Uint(_) | Value::Double(_) => Prop::Number(value.as_f64()?),
            Value::Text(text) => Prop::Text(text.clone()),
            Value::Node(node) => Prop::Node(node.0),
            Value::List(list) if list.len() == 3 => Prop::Triple([list[0], list[1], list[2]]),
            _ => return None,
        })
    }
}

/// The timed write a staged value is sent as when it has a curve of its own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Curve {
    pub(crate) duration_ms: f64,
    pub(crate) samples: Vec<f64>,
}

/// A write held until the callback completes.
#[derive(Clone, Debug)]
pub(crate) struct Staged {
    pub(crate) node: u64,
    pub(crate) key: String,
    pub(crate) value: Prop,
    pub(crate) curve: Option<Curve>,
}

/// The properties of a window that a timed write can move: `host/client_animation.ts`.
pub(crate) const ANIMATED_KEYS: [&str; 8] = ["x", "y", "width", "height", "opacity", "z", "rotation", "scale"];

/// Whether the tree takes a timed write of `key`.
pub(crate) fn animated(key: &str) -> bool {
    ANIMATED_KEYS.contains(&key)
}

/// What `set` would answer for this write, without queuing it: the node is there, the property exists and can be written, the value is
/// of its kind and, for a timed write, the tree can animate it.
pub(crate) fn check(g: &Host, node: u64, key: &str, value: &Prop, timed: bool) -> Res<()> {
    let handle = g.node(NodeId(node));
    let class = handle.class().map_err(|_| {
        Fail::new(
            gnoblin_core_abi::E_NO_SUCH_NODE,
            format!("node {node} is not in the tree"),
        )
    })?;
    let member = g
        .member(class, gnoblin_core::host::MemberKind::Property, key)
        .map_err(|_| Fail::no_such(format!("node {node} has no property `{key}`")))?;
    if member.readonly {
        return Err(Fail::refused(
            ErrorCode::ReadOnly,
            format!("`{key}` of node {node} is read-only"),
        ));
    }
    if timed && !animated(key) {
        return Err(Fail::refused(
            ErrorCode::Unsupported,
            format!("`{key}` of node {node} cannot be animated"),
        ));
    }
    use gnoblin_core_abi as abi;
    let fits = match (member.value_kind, value) {
        (abi::VALUE_DOUBLE | abi::VALUE_INT | abi::VALUE_UINT, Prop::Number(number)) => number.is_finite(),
        (abi::VALUE_BOOL, Prop::Bool(_)) | (abi::VALUE_TEXT, Prop::Text(_)) | (abi::VALUE_NODE, Prop::Node(_)) => true,
        (abi::VALUE_LIST, Prop::Triple(list)) => list.iter().all(|part| part.is_finite()),
        _ => false,
    };
    if fits {
        Ok(())
    } else {
        Err(Fail::type_error(format!(
            "`{key}` of node {node} does not take {value:?}"
        )))
    }
}
