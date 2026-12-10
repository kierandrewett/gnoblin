//! The tree transaction layer on the wire: a plugin's `op` records as a [`TreeTransaction`], and the changes a committed
//! transaction made as `change` records.
//!
//! The compositor's tree host reads every transaction through [`transaction_from_wire`] and writes every change batch
//! and snapshot property through [`changes_payload`] and [`set_record`]. A test that stands in for the compositor
//! (`gnoblin-testkit`'s fake) uses the same functions, so a write means one thing to both. The value kinds are
//! `gnoblin_proto::tree_value`'s table; an effect entry is `crate::tree_effects`'.

use gnoblin_proto::tree::tree::ChangesPayload;
use gnoblin_proto::tree::{change, op};
use gnoblin_proto::tree_value::WireValue;
use gnoblin_secret::SecretText;
use gnoblin_types::NodeId;

use crate::transaction::{Code, PointerInput, Timing, TreeChange, TreeOp, TreeRefusal, TreeTransaction, TreeValue};
use crate::tree_effects::{ShaderCheck, pass_from_wire, wire_from_pass};

/// A transaction the wire form of refused: the refusal the reply carries, and, for an effect entry that is not a pass the
/// renderer can draw, the reason, which belongs in the log (a shader's line and column, the setting being off) and not
/// in the reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireRefusal {
    /// The refusal: the op that did not convert and why.
    pub refusal: TreeRefusal,
    /// Why an effect entry was refused, when that is what refused the op.
    pub reason: Option<String>,
}

/// A transaction from its wire ops. The first op that does not convert refuses the batch,
/// with its position as `failed_op`. `shaders` checks a `shader` effect's source.
///
/// # Errors
///
/// The first op that does not convert: a kind this build does not know, or a value it cannot carry, is `bad-value`.
pub fn transaction_from_wire(
    ops: Vec<op::Properties>,
    shaders: &dyn ShaderCheck,
) -> Result<TreeTransaction, WireRefusal> {
    let converted = ops
        .into_iter()
        .enumerate()
        .map(|(index, op)| {
            tree_op(op, shaders).map_err(|(code, reason)| WireRefusal {
                refusal: TreeRefusal {
                    failed_op: i32::try_from(index).unwrap_or(i32::MAX),
                    code,
                },
                reason,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(TreeTransaction::new(converted))
}

/// The changes a committed transaction published, as the `changes` event.
#[must_use]
pub fn changes_payload(serial: u64, changes: &[TreeChange]) -> ChangesPayload {
    ChangesPayload {
        serial,
        changes: changes.iter().map(change_record).collect(),
    }
}

/// One applied change as its wire record.
fn change_record(change: &TreeChange) -> change::Properties {
    match change {
        TreeChange::Created { node, class, index } => change::Properties {
            kind: "created".to_owned(),
            node: node.get(),
            class: class.clone(),
            index: wire_index(*index),
            ..Default::default()
        },
        TreeChange::Parented { node, parent, index } => change::Properties {
            kind: "parented".to_owned(),
            node: node.get(),
            parent: parent.get(),
            index: wire_index(*index),
            ..Default::default()
        },
        TreeChange::Set { node, key, value } => set_record(*node, key, value),
        TreeChange::Destroyed { node, removed } => change::Properties {
            kind: "destroyed".to_owned(),
            node: node.get(),
            removed: removed.iter().map(|removed| removed.get()).collect(),
            ..Default::default()
        },
    }
}

/// The `set` record that carries `key` of `node` as `value`. The live `set` event and the
/// snapshot's property list both use it, so a value reads the same in either.
#[must_use]
pub fn set_record(node: NodeId, key: &str, value: &TreeValue) -> change::Properties {
    let mut properties = change::Properties {
        kind: "set".to_owned(),
        node: node.get(),
        key: key.to_owned(),
        ..Default::default()
    };
    wire_value(value).write_to(&mut properties);
    properties
}

/// A tree value as the wire carries it: a nil node is `0`, and an effect pass is its wire record.
fn wire_value(value: &TreeValue) -> WireValue {
    match value {
        TreeValue::Bool(value) => WireValue::Bool(*value),
        TreeValue::Int(value) => WireValue::Int(*value),
        TreeValue::Uint(value) => WireValue::Uint(*value),
        TreeValue::Double(value) => WireValue::Double(*value),
        TreeValue::Text(value) => WireValue::Text(value.clone()),
        TreeValue::Node(value) => WireValue::Node(value.map_or(0, NodeId::get)),
        TreeValue::ListDouble(value) => WireValue::ListDouble(value.clone()),
        TreeValue::ListText(value) => WireValue::ListText(value.clone()),
        TreeValue::Effects(value) => WireValue::ListEffect(value.iter().map(wire_from_pass).collect()),
        TreeValue::Bytes(value) => WireValue::Bytes(value.clone()),
    }
}

/// A tree value from the value the wire carried. A list of effects refuses the whole value when one entry is not a pass
/// the renderer can draw, so a partial chain is never written; the reason is returned beside `bad-value`.
///
/// # Errors
///
/// `bad-value`, with the reason an effect entry was refused.
pub fn tree_value(value: WireValue, shaders: &dyn ShaderCheck) -> Result<TreeValue, (Code, Option<String>)> {
    Ok(match value {
        WireValue::Bool(value) => TreeValue::Bool(value),
        WireValue::Int(value) => TreeValue::Int(value),
        WireValue::Uint(value) => TreeValue::Uint(value),
        WireValue::Double(value) => TreeValue::Double(value),
        WireValue::Text(value) => TreeValue::Text(value),
        WireValue::Node(value) => TreeValue::Node((value != 0).then(|| NodeId::new(value))),
        WireValue::ListDouble(value) => TreeValue::ListDouble(value),
        WireValue::ListText(value) => TreeValue::ListText(value),
        WireValue::Bytes(value) => TreeValue::Bytes(value),
        WireValue::ListEffect(entries) => TreeValue::Effects(
            entries
                .iter()
                .map(|entry| pass_from_wire(entry, shaders).map_err(|reason| (Code::BadValue, Some(reason))))
                .collect::<Result<Vec<_>, _>>()?,
        ),
    })
}

/// One wire op as a transaction op. A kind this build does not know, or a value it cannot
/// carry, is `bad-value`.
fn tree_op(mut op: op::Properties, shaders: &dyn ShaderCheck) -> Result<TreeOp, (Code, Option<String>)> {
    let node = NodeId::new(op.node);
    Ok(match op.kind.as_str() {
        "new" => TreeOp::New {
            class: std::mem::take(&mut op.class),
            id: NodeId::new(op.id),
        },
        "insert" => TreeOp::Insert {
            node,
            parent: NodeId::new(op.parent),
            // A negative index appends.
            index: usize::try_from(op.index).ok(),
        },
        "destroy" => TreeOp::Destroy { node },
        "placed" => TreeOp::Placed { node },
        "input" => TreeOp::Input {
            node,
            seat: NodeId::new(op.seat),
            input: pointer_input(&op).map_err(|code| (code, None))?,
        },
        "set" => {
            // The kinds the wire carries are its table's ([`WireValue`]); any other kind is `bad-value`.
            let value = WireValue::take_from(&mut op).map_err(|_| (Code::BadValue, None))?;
            TreeOp::Set {
                node,
                key: std::mem::take(&mut op.key),
                value: tree_value(value, shaders)?,
                timing: timing(&op),
            }
        }
        "call" => {
            // The password (or chord) moves out of the wire op into a value that never prints and
            // is wiped on drop, before anything else can fail; the wire op is left empty.
            let text = SecretText::new(std::mem::take(&mut op.text));
            TreeOp::TreeCall {
                node,
                method: std::mem::take(&mut op.method),
                args: call_args(&op.args).map_err(|code| (code, None))?,
                text,
                token: op.token,
            }
        }
        _ => return Err((Code::BadValue, None)),
    })
}

/// The pointer input an `input` op carries. An unknown `input_kind`, or a button or state that
/// does not fit, is `bad-value`.
fn pointer_input(op: &op::Properties) -> Result<PointerInput, Code> {
    let button = u32::try_from(op.button).map_err(|_| Code::BadValue)?;
    Ok(match op.input_kind.as_str() {
        "motion" => PointerInput::Motion { x: op.x, y: op.y },
        "button" => PointerInput::Button {
            x: op.x,
            y: op.y,
            button,
            pressed: match op.state {
                0 => false,
                1 => true,
                _ => return Err(Code::BadValue),
            },
        },
        "scroll" => PointerInput::Scroll {
            x: op.x,
            y: op.y,
            dx: op.dx,
            dy: op.dy,
        },
        "leave" => PointerInput::Leave,
        _ => return Err(Code::BadValue),
    })
}

/// The timing of a `set`: an instant set has none of a duration, samples, a delay or a `tween`. A duration of
/// zero with samples is kept, so the layer refuses it as out of range; so is a delay or a `tween` with no duration,
/// which asks for an animation the write does not carry.
fn timing(op: &op::Properties) -> Option<Timing> {
    if op.seconds == 0.0 && op.samples.is_empty() && op.delay == 0.0 && op.tween == 0 {
        None
    } else {
        Some(Timing {
            seconds: op.seconds,
            delay: op.delay,
            group: (op.tween != 0).then(|| NodeId::new(op.tween)),
            samples: op.samples.clone(),
        })
    }
}

/// A call's arguments: little-endian `i64`s packed back to back. Bytes that do not make whole
/// `i64`s are `bad-value`.
fn call_args(bytes: &[u8]) -> Result<Vec<i64>, Code> {
    let (chunks, rest) = bytes.as_chunks::<8>();
    if !rest.is_empty() {
        return Err(Code::BadValue);
    }
    Ok(chunks.iter().map(|chunk| i64::from_le_bytes(*chunk)).collect())
}

/// A position as the wire's signed index.
#[must_use]
pub fn wire_index(index: usize) -> i64 {
    i64::try_from(index).unwrap_or(i64::MAX)
}
