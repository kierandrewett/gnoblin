//! The plugin's mirror of the scene tree, the transaction builder that writes to it,
//! and the link trait that carries both over the owner socket.
//!
//! The compositor owns the tree. The plugin holds a mirror rebuilt from a snapshot and
//! advanced by change batches, each stamped with a serial. Writes made inside one tick
//! are gathered by a [`TxBuilder`] that reads through its own overlay, so a write is
//! visible to later reads in the same tick without touching the mirror. Only a
//! transaction the compositor applies changes the mirror, through the change batch it
//! publishes; a refused transaction therefore leaves the mirror exactly as it was.
//!
//! The tree holds a node's `width` and `height` in whole pixels, and the compositor refuses any other number, so
//! [`TxBuilder::set_animated`], which every write of a size passes through, rounds the size a plugin gives.
//!
//! This module is pure Rust and knows nothing of any script runtime. The `core` table of a plugin runtime is built
//! on it in `tree_core`.

use std::collections::BTreeMap;
use std::sync::Arc;

use std::fmt::Write as _;

pub use gnoblin_proto::tree::effect;
use gnoblin_proto::tree_value::{ValueKind, WireValue};
use gnoblin_secret::SecretText;

/// A node id. Zero is nil.
pub type NodeId = u64;

/// The nil node id: the parent of the root and of every node not yet inserted.
pub const NIL: NodeId = 0;

/// The plugin's name for a class the wire carries by its schema name: `seat` is `Seat`. The
/// schema names are lowercase; the plugin's classes are their names with the first letter
/// capitalised (`tree_core::tree_classes`).
pub fn class_name(wire: &str) -> String {
    let lower = wire.to_ascii_lowercase();
    let mut chars = lower.chars();
    chars
        .next()
        .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

/// The schema name the wire carries for a plugin class: `Seat` is `seat`. The compositor
/// checks classes by exact schema name, so a class the plugin creates is sent this way.
pub fn wire_class(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// A property value, one variant per `value_kind` the wire carries ([`ValueKind`]).
#[derive(Clone, Debug, PartialEq)]
pub enum MirrorValue {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    Text(String),
    Node(NodeId),
    List(Vec<f64>),
    Texts(Vec<String>),
    Effects(Vec<effect::Properties>),
    /// Shared, not owned: a transaction's first write to a node copies the node's properties into its overlay, and a picture's
    /// bytes (a `buffer`'s `pixels`) are shared by that copy, the mirror and the queued op instead of copied each time.
    Bytes(Arc<[u8]>),
}

impl MirrorValue {
    /// The wire kind this value is sent as.
    pub const fn kind(&self) -> ValueKind {
        match self {
            Self::Bool(_) => ValueKind::Bool,
            Self::Int(_) => ValueKind::Int,
            Self::Uint(_) => ValueKind::Uint,
            Self::Double(_) => ValueKind::Double,
            Self::Text(_) => ValueKind::Text,
            Self::Node(_) => ValueKind::Node,
            Self::List(_) => ValueKind::ListDouble,
            Self::Texts(_) => ValueKind::ListText,
            Self::Effects(_) => ValueKind::ListEffect,
            Self::Bytes(_) => ValueKind::Bytes,
        }
    }

    /// The wire `value_kind` this value is sent as (`list_double`, `list_text`, ...), named for a refusal message.
    pub const fn kind_name(&self) -> &'static str {
        self.kind().as_str()
    }
}

impl From<WireValue> for MirrorValue {
    fn from(value: WireValue) -> Self {
        match value {
            WireValue::Bool(value) => Self::Bool(value),
            WireValue::Int(value) => Self::Int(value),
            WireValue::Uint(value) => Self::Uint(value),
            WireValue::Double(value) => Self::Double(value),
            WireValue::Text(value) => Self::Text(value),
            WireValue::Node(value) => Self::Node(value),
            WireValue::ListDouble(value) => Self::List(value),
            WireValue::ListText(value) => Self::Texts(value),
            WireValue::ListEffect(value) => Self::Effects(value),
            WireValue::Bytes(value) => Self::Bytes(value.into()),
        }
    }
}

impl From<MirrorValue> for WireValue {
    fn from(value: MirrorValue) -> Self {
        match value {
            MirrorValue::Bool(value) => Self::Bool(value),
            MirrorValue::Int(value) => Self::Int(value),
            MirrorValue::Uint(value) => Self::Uint(value),
            MirrorValue::Double(value) => Self::Double(value),
            MirrorValue::Text(value) => Self::Text(value),
            MirrorValue::Node(value) => Self::Node(value),
            MirrorValue::List(value) => Self::ListDouble(value),
            MirrorValue::Texts(value) => Self::ListText(value),
            MirrorValue::Effects(value) => Self::ListEffect(value),
            MirrorValue::Bytes(value) => Self::Bytes(value.to_vec()),
        }
    }
}

impl MirrorValue {
    fn dump(&self) -> String {
        match self {
            Self::Bool(v) => format!("bool {v}"),
            Self::Int(v) => format!("int {v}"),
            Self::Uint(v) => format!("uint {v}"),
            Self::Double(v) => format!("double {v:?}"),
            Self::Text(v) => format!("text {v:?}"),
            Self::Node(v) => format!("node {v}"),
            Self::List(v) => format!("list {v:?}"),
            Self::Texts(v) => format!("texts {v:?}"),
            Self::Effects(v) => format!("effects {v:?}"),
            Self::Bytes(v) => format!("bytes <{} bytes>", v.len()),
        }
    }
}

/// One node of a snapshot chunk.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotNode {
    pub id: NodeId,
    pub parent: NodeId,
    pub index: i64,
    pub class: String,
    /// The node's title; empty when it has none. Stored as the `title` property when set.
    pub title: String,
    /// The node's app id; empty when it has none. Stored as the `app_id` property when set.
    pub app_id: String,
    /// The node's property values that differ from their schema defaults, by schema name.
    /// A property at its default is absent, so reads of it return the default.
    pub props: Vec<(String, MirrorValue)>,
}

/// What a change entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorChangeKind {
    Created,
    Parented,
    Set,
    Destroyed,
}

/// One entry of a change batch. Fields the kind does not use are zero or empty.
#[derive(Clone, Debug, PartialEq)]
pub struct MirrorChange {
    pub kind: MirrorChangeKind,
    pub node: NodeId,
    pub class: String,
    pub parent: NodeId,
    pub index: i64,
    pub key: String,
    pub value: Option<MirrorValue>,
    pub removed: Vec<NodeId>,
}

/// How an animated write plays, for [`TickTx::set_animated`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TxAnimation {
    /// The duration in seconds; `None` is an instant set.
    pub seconds: Option<f64>,
    /// The seconds to wait before the animation starts; `None` is none.
    pub delay: Option<f64>,
    /// The `tween` node whose `progress`, `paused` and `reverse` drive the animation; `None` is none.
    pub tween: Option<NodeId>,
    /// The curve's samples; `None` is instant.
    pub samples: Option<Vec<f64>>,
}

/// One write, as sent in a transaction.
#[derive(Clone, Debug, PartialEq)]
pub enum TxOp {
    New {
        id: NodeId,
        class: String,
    },
    Set {
        node: NodeId,
        key: String,
        value: MirrorValue,
        seconds: Option<f64>,
        /// The seconds the animation waits before it starts; `None` is none.
        delay: Option<f64>,
        /// The `tween` node whose play state drives the animation; `None` is none.
        tween: Option<NodeId>,
        samples: Option<Vec<f64>>,
    },
    Insert {
        node: NodeId,
        parent: NodeId,
        index: i64,
    },
    Destroy {
        node: NodeId,
    },
    Call {
        node: NodeId,
        method: String,
        args: Vec<u8>,
        /// The token the compositor answers this call under.
        token: u64,
        /// The op's text: a seat claim's chord, or a password. Empty for every other call. Held
        /// as a [`SecretText`], so it never prints; the transaction wipes it after the send.
        text: SecretText,
    },
}

/// A transaction: the ops of one tick, stamped with the batch the plugin last applied.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeTx {
    pub base_serial: u64,
    pub serial: u64,
    pub ops: Vec<TxOp>,
}

/// The compositor's answer to a transaction.
#[derive(Clone, Debug, PartialEq)]
pub struct TxReply {
    pub serial: u64,
    pub applied: bool,
    /// The index of the first op that failed, or -1 when all applied.
    pub failed_op: i64,
    /// The refusal code, empty when applied.
    pub code: String,
    /// The subtree ids a destroy removed.
    pub removed: Vec<NodeId>,
}

/// The fields an input or request event carries, as the compositor's `event` signal names them. Which ones mean
/// something depends on the kind: `x` and `y` (node-local) for the pointer kinds, `button` for a press and a
/// release, `dx` and `dy` for a scroll, `key`, `text` and `pressed` for a key, `request` for a client request.
#[derive(Clone, Default, PartialEq)]
pub struct EventFields {
    pub x: f64,
    pub y: f64,
    pub button: u64,
    pub dx: f64,
    pub dy: f64,
    /// The xkbcommon name of the keysym (`Return`, `Escape`, `a`). Typed into a passphrase entry it is the
    /// passphrase, so `Debug` shows only its length.
    pub key: String,
    /// What the key types, empty for a key that types nothing. `Debug` shows only its length.
    pub text: String,
    pub pressed: bool,
    pub request: String,
}

impl std::fmt::Debug for EventFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventFields")
            .field("x", &self.x)
            .field("y", &self.y)
            .field("button", &self.button)
            .field("dx", &self.dx)
            .field("dy", &self.dy)
            .field("key", &format_args!("<{} bytes>", self.key.len()))
            .field("text", &format_args!("<{} bytes>", self.text.len()))
            .field("pressed", &self.pressed)
            .field("request", &self.request)
            .finish()
    }
}

/// An input event addressed to a node.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeEvent {
    pub frame: u64,
    pub seq: u64,
    pub node: NodeId,
    pub kind: String,
    pub fields: EventFields,
}

/// A claimed chord the compositor saw change state: `claim` is the id the script side allocated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeChord {
    pub claim: i64,
    pub chord: String,
    pub state: String,
}

/// A claimed touchpad gesture the compositor saw advance: `claim` is the id the script side allocated.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeGesture {
    pub claim: i64,
    pub kind: String,
    pub fingers: i64,
    pub phase: String,
    pub dx: f64,
    pub dy: f64,
    pub scale: f64,
    pub rotation: f64,
}

/// A claimed pointer chord's drag the compositor saw advance: `claim` is the id the plugin allocated. `phase` is
/// `start`, `update`, `end` or `cancel`; `x` and `y` are the pointer's global place and `dx` and `dy` its movement
/// since `start`; `button` is the chord's button number and `modifiers` the chord's modifiers as it spells them;
/// `time` is the input event's time in milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct TreePointerChord {
    pub claim: i64,
    pub phase: String,
    pub x: f64,
    pub y: f64,
    pub dx: f64,
    pub dy: f64,
    pub button: i64,
    pub modifiers: String,
    pub time: i64,
}

/// A button of a pointer a `claim_pointer` claimed went down or up: `claim` is the id the plugin allocated, `button` the
/// `evdev` code, `state` `press` or `release`, `x` and `y` the pointer's global place and `time` the input event's time in
/// milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct TreePointerButton {
    pub claim: i64,
    pub button: i64,
    pub state: String,
    pub x: f64,
    pub y: f64,
    pub time: i64,
}

/// The reply to attach: the epoch this plugin holds, the root and the snapshot serial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attached {
    pub epoch: u64,
    pub root: NodeId,
    pub serial: u64,
}

/// Everything the compositor can send on the tree namespace.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeIncoming {
    Attached(Attached),
    Snapshot {
        serial: u64,
        chunk: u32,
        last: bool,
        nodes: Vec<SnapshotNode>,
    },
    Changes {
        serial: u64,
        changes: Vec<MirrorChange>,
    },
    Reply(TxReply),
    Answer {
        token: u64,
        result: Vec<u8>,
        error: String,
    },
    /// A timed `set` ended (`track_ended`): `node`'s `property` reached its target (`completed`) or was cut short.
    /// `tween` is the `tween` node the write joined, or `None`.
    TrackEnded {
        node: NodeId,
        property: String,
        completed: bool,
        tween: Option<NodeId>,
    },
    Event(TreeEvent),
    Chord(TreeChord),
    Gesture(TreeGesture),
    PointerChord(TreePointerChord),
    PointerButton(TreePointerButton),
}

/// A failure of the link itself: the socket closed or a frame did not decode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkError(pub String);

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LinkError {}

/// The seam between the mirror and the owner socket. The socket implementation lives in
/// `tree_link`; tests use an in-memory compositor.
pub trait TreeLink {
    /// Ask for a snapshot. The attach reply and the snapshot chunks arrive through [`TreeLink::poll`].
    fn attach(&mut self, version: u64) -> Result<(), LinkError>;
    /// Send one transaction. Its reply arrives through [`TreeLink::poll`].
    fn transact(&mut self, tx: &TreeTx) -> Result<(), LinkError>;
    /// Drain everything that has arrived since the last call, in arrival order. It never waits for bytes that have
    /// not arrived: a link with a socket looks first whether there is anything to read.
    fn poll(&mut self) -> Result<Vec<TreeIncoming>, LinkError>;
    /// The descriptor that becomes readable when the compositor sends something, for a loop that sleeps on several
    /// connections at once. `None` for a link with no descriptor, which is every in-memory one.
    fn wait_fd(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        None
    }
    /// How long until whoever relays this link has work of its own that no message announces: the next timer of the core that holds
    /// the compositor's connection for a plugin. `Some(ZERO)` when one is due, `None` when none waits or the link has no such party.
    fn next_wake(&self) -> Option<std::time::Duration> {
        None
    }
}

/// The mirror's view of one node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeRecord {
    pub class: String,
    pub parent: NodeId,
    pub children: Vec<NodeId>,
    pub props: BTreeMap<String, MirrorValue>,
}

/// Why the mirror refused a snapshot or a change batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorError {
    /// The batch is not the next one after the mirror's serial: a batch was missed.
    /// The plugin must reattach and rebuild the mirror from a fresh snapshot (F23).
    Gap { expected: u64, got: u64 },
    /// A change named a node the mirror does not hold, or was otherwise inconsistent.
    /// The mirror is not usable after this error: reattach.
    Inconsistent(String),
    /// A snapshot did not describe a tree, or its chunks did not arrive in order.
    Snapshot(String),
}

impl std::fmt::Display for MirrorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gap { expected, got } => write!(f, "change batch {got} arrived, expected {expected}"),
            Self::Inconsistent(why) => write!(f, "inconsistent change batch: {why}"),
            Self::Snapshot(why) => write!(f, "bad snapshot: {why}"),
        }
    }
}

impl std::error::Error for MirrorError {}

/// What [`TreeMirror::apply_changes`] did with a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorApplied {
    MirrorApplied,
    /// The batch was at or before the mirror's serial: it is stale and was ignored (F24).
    Ignored,
}

/// The plugin's copy of the tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeMirror {
    epoch: u64,
    root: NodeId,
    serial: u64,
    nodes: BTreeMap<NodeId, NodeRecord>,
}

impl TreeMirror {
    /// An empty mirror, before the first snapshot.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Build a mirror from a whole snapshot: the nodes of every chunk, in any order.
    pub fn from_snapshot(epoch: u64, root: NodeId, serial: u64, nodes: &[SnapshotNode]) -> Result<Self, MirrorError> {
        let mut map: BTreeMap<NodeId, NodeRecord> = BTreeMap::new();
        for node in nodes {
            if node.id == NIL {
                return Err(MirrorError::Snapshot("node id zero".to_owned()));
            }
            let mut record = NodeRecord {
                class: class_name(&node.class),
                parent: node.parent,
                ..NodeRecord::default()
            };
            for (key, text) in [("title", &node.title), ("app_id", &node.app_id)] {
                if !text.is_empty() {
                    record.props.insert(key.to_owned(), MirrorValue::Text(text.clone()));
                }
            }
            for (key, value) in &node.props {
                record.props.insert(key.clone(), value.clone());
            }
            if map.insert(node.id, record).is_some() {
                return Err(MirrorError::Snapshot(format!("node {} listed twice", node.id)));
            }
        }
        if !map.contains_key(&root) {
            return Err(MirrorError::Snapshot(format!("root {root} is not in the snapshot")));
        }
        let mut order: Vec<(NodeId, i64, NodeId)> = nodes.iter().map(|n| (n.parent, n.index, n.id)).collect();
        order.sort_unstable();
        for (parent, _, id) in order {
            if parent == NIL {
                continue;
            }
            let Some(record) = map.get_mut(&parent) else {
                return Err(MirrorError::Snapshot(format!("node {id} has missing parent {parent}")));
            };
            record.children.push(id);
        }
        Ok(Self {
            epoch,
            root,
            serial,
            nodes: map,
        })
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The serial of the last change batch applied, or of the snapshot.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn node(&self, id: NodeId) -> Option<&NodeRecord> {
        self.nodes.get(&id)
    }

    /// The whole mirror as the snapshot nodes a compositor would send, in id order: what a second holder of the same view
    /// boots from (`class` is the schema's name, `index` the node's place among its parent's children).
    pub fn to_snapshot(&self) -> Vec<SnapshotNode> {
        self.nodes
            .iter()
            .map(|(id, record)| {
                let index = self
                    .nodes
                    .get(&record.parent)
                    .and_then(|parent| parent.children.iter().position(|child| child == id))
                    .map_or(0, |at| i64::try_from(at).unwrap_or(i64::MAX));
                SnapshotNode {
                    id: *id,
                    parent: record.parent,
                    index,
                    class: wire_class(&record.class),
                    title: String::new(),
                    app_id: String::new(),
                    props: record
                        .props
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect(),
                }
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Every node the mirror holds, in id order. A node need not hang under the root: the compositor makes a
    /// window without a parent, and a plugin parents it.
    pub fn ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.keys().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// A property the mirror holds. `None` means the mirror has not seen it set.
    pub fn value(&self, id: NodeId, key: &str) -> Option<&MirrorValue> {
        self.node(id)?.props.get(key)
    }

    /// Moves the serial forward to `serial` without a change batch, for a serial the compositor advanced and
    /// published no changes for (a transaction that only made calls). Never moves it back.
    pub fn advance_serial(&mut self, serial: u64) {
        self.serial = self.serial.max(serial);
    }

    /// Apply one change batch published at `serial`.
    ///
    /// A batch at or before the mirror's serial is stale and ignored (F24). A batch past
    /// the next serial means one was missed: [`MirrorError::Gap`] (F23). Any other error
    /// leaves the mirror half-applied, so the caller must reattach and rebuild it.
    pub fn apply_changes(&mut self, serial: u64, changes: &[MirrorChange]) -> Result<MirrorApplied, MirrorError> {
        if serial <= self.serial {
            return Ok(MirrorApplied::Ignored);
        }
        let expected = self.serial + 1;
        if serial != expected {
            return Err(MirrorError::Gap { expected, got: serial });
        }
        for change in changes {
            self.apply_change(change)?;
        }
        self.serial = serial;
        Ok(MirrorApplied::MirrorApplied)
    }

    fn apply_change(&mut self, change: &MirrorChange) -> Result<(), MirrorError> {
        match change.kind {
            MirrorChangeKind::Created => {
                if self.nodes.contains_key(&change.node) {
                    return Err(inconsistent(format!("node {} created twice", change.node)));
                }
                self.nodes.insert(
                    change.node,
                    NodeRecord {
                        class: class_name(&change.class),
                        ..NodeRecord::default()
                    },
                );
                Ok(())
            }
            MirrorChangeKind::Parented => {
                self.require(change.node)?;
                if change.parent != NIL {
                    self.require(change.parent)?;
                    if self.is_within(change.parent, change.node) {
                        return Err(inconsistent(format!("node {} parented under itself", change.node)));
                    }
                }
                self.detach(change.node);
                self.nodes.entry(change.node).and_modify(|r| r.parent = change.parent);
                if change.parent != NIL {
                    self.attach_at(change.parent, change.node, change.index);
                }
                Ok(())
            }
            MirrorChangeKind::Set => {
                let Some(value) = change.value.clone() else {
                    return Err(inconsistent(format!("set of {} has no value", change.key)));
                };
                self.require(change.node)?;
                if let Some(record) = self.nodes.get_mut(&change.node) {
                    record.props.insert(change.key.clone(), value);
                }
                Ok(())
            }
            MirrorChangeKind::Destroyed => {
                self.require(change.node)?;
                self.detach(change.node);
                // `removed` is the whole subtree, the root included, as the scene reports it; a list
                // that omits the root still removes it. Each node is removed once.
                let mut ids = vec![change.node];
                ids.extend(change.removed.iter().copied().filter(|id| *id != change.node));
                for id in &ids {
                    if self.nodes.remove(id).is_none() {
                        return Err(inconsistent(format!("destroyed node {id} is not in the mirror")));
                    }
                }
                Ok(())
            }
        }
    }

    fn require(&self, id: NodeId) -> Result<(), MirrorError> {
        if self.nodes.contains_key(&id) {
            Ok(())
        } else {
            Err(inconsistent(format!("node {id} is not in the mirror")))
        }
    }

    /// Whether `id` is `ancestor` or lies beneath it.
    fn is_within(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        while id != NIL {
            if id == ancestor {
                return true;
            }
            id = self.nodes.get(&id).map_or(NIL, |r| r.parent);
        }
        false
    }

    /// Remove `id` from its parent's children and clear its parent link.
    fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.nodes.get(&id).map(|r| r.parent) else {
            return;
        };
        if let Some(record) = self.nodes.get_mut(&parent) {
            record.children.retain(|child| *child != id);
        }
        if let Some(record) = self.nodes.get_mut(&id) {
            record.parent = NIL;
        }
    }

    fn attach_at(&mut self, parent: NodeId, id: NodeId, index: i64) {
        if let Some(record) = self.nodes.get_mut(&parent) {
            let at = usize::try_from(index).map_or(record.children.len(), |i| i.min(record.children.len()));
            record.children.insert(at, id);
        }
    }

    /// A deterministic text rendering of the whole mirror, for replay comparisons.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "epoch {} root {} serial {}", self.epoch, self.root, self.serial);
        for (id, record) in &self.nodes {
            let _ = writeln!(
                out,
                "node {id} class={} parent={} children={:?}",
                record.class, record.parent, record.children
            );
            for (key, value) in &record.props {
                let _ = writeln!(out, "  {key} = {}", value.dump());
            }
        }
        out
    }
}

fn inconsistent(why: String) -> MirrorError {
    MirrorError::Inconsistent(why)
}

/// Gathers one snapshot from its chunks. A reattach starts a new builder.
#[derive(Debug)]
pub struct SnapshotBuilder {
    epoch: u64,
    root: NodeId,
    serial: u64,
    next_chunk: u32,
    nodes: Vec<SnapshotNode>,
}

impl SnapshotBuilder {
    /// Start a snapshot from the attach reply.
    pub fn new(attached: Attached) -> Self {
        Self {
            epoch: attached.epoch,
            root: attached.root,
            serial: attached.serial,
            next_chunk: 0,
            nodes: Vec::new(),
        }
    }

    /// Add one chunk. Returns the finished mirror when `last` is set.
    pub fn chunk(
        &mut self,
        serial: u64,
        chunk: u32,
        last: bool,
        nodes: Vec<SnapshotNode>,
    ) -> Result<Option<TreeMirror>, MirrorError> {
        if serial != self.serial {
            return Err(MirrorError::Snapshot(format!(
                "chunk of serial {serial} in a snapshot of serial {}",
                self.serial
            )));
        }
        if chunk != self.next_chunk {
            return Err(MirrorError::Snapshot(format!(
                "chunk {chunk} arrived, expected {}",
                self.next_chunk
            )));
        }
        self.next_chunk += 1;
        self.nodes.extend(nodes);
        if last {
            let nodes = std::mem::take(&mut self.nodes);
            TreeMirror::from_snapshot(self.epoch, self.root, self.serial, &nodes).map(Some)
        } else {
            Ok(None)
        }
    }
}

/// Why a write was refused by the plugin's own checks, before it was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxError {
    /// The node is not in the tree (or was destroyed earlier in this tick).
    UnknownNode(NodeId),
    /// The id is already in use.
    Exists(NodeId),
    /// The insert would make a node its own ancestor.
    Cycle(NodeId),
    /// The root cannot be destroyed or reparented.
    Root(NodeId),
}

impl std::fmt::Display for TxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownNode(id) => write!(f, "no node {id}"),
            Self::Exists(id) => write!(f, "node {id} already exists"),
            Self::Cycle(id) => write!(f, "inserting {id} would make it its own ancestor"),
            Self::Root(id) => write!(f, "node {id} is the root"),
        }
    }
}

impl std::error::Error for TxError {}

/// What destroying a node took with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Destroyed {
    /// The ids removed beneath the node, not the node itself.
    pub removed: Vec<NodeId>,
    /// The `(holder, key)` of each stored node reference that became nil.
    pub cleared: Vec<(NodeId, String)>,
}

/// Collects the writes of one tick. The builder owns only its pending ops and an overlay of
/// the nodes it wrote, so it can sit beside the mirror it reads in one struct without a
/// self-reference. Every method that reads or writes takes the mirror the tick started from;
/// reads see this tick's writes first, and that mirror is never changed.
///
/// The writes of a transaction that is sent but not yet answered stay readable to the ticks after it: what the
/// plugin wrote is what it reads until the compositor's batch brings the same into the mirror, so a binding that
/// runs in between finds the nodes it made and the values it set (`SentWrites`, `seeded`, `settle`).
#[derive(Clone, Debug, Default)]
pub struct TxBuilder {
    overlay: BTreeMap<NodeId, Option<NodeRecord>>,
    ops: Vec<TxOp>,
    /// The property writes of the transactions in flight, for the nodes the mirror already holds.
    in_flight: BTreeMap<NodeId, BTreeMap<String, MirrorValue>>,
    /// The carried nodes of earlier ticks the overlay holds for want of the mirror.
    seeds: Vec<NodeId>,
    /// The carried nodes the mirror held when they were carried (moved, not made): one the mirror loses was
    /// destroyed by the compositor.
    held: Vec<NodeId>,
}

/// What a sent transaction wrote, kept readable until it is answered.
#[derive(Debug, Default)]
pub struct SentWrites {
    /// The nodes it made, and the nodes it moved or gave children to, as they stand: the mirror does not show the
    /// change yet.
    pub nodes: Vec<(NodeId, NodeRecord)>,
    /// Which of `nodes` the mirror held already.
    pub held: Vec<NodeId>,
    /// The properties it set on nodes the mirror holds.
    pub props: BTreeMap<NodeId, BTreeMap<String, MirrorValue>>,
}

impl TxBuilder {
    /// An empty builder for one tick.
    pub fn new() -> Self {
        Self::default()
    }

    /// A builder with no writes that still reads what `sent` wrote. The transaction is in flight and nothing but
    /// the plugin writes those nodes and properties, so reading them as the plugin left them is exact until the
    /// compositor's batch brings them into the mirror.
    pub fn seeded(sent: SentWrites) -> Self {
        Self {
            seeds: sent.nodes.iter().map(|(id, _)| *id).collect(),
            held: sent.held,
            overlay: sent.nodes.into_iter().map(|(id, record)| (id, Some(record))).collect(),
            ops: Vec::new(),
            in_flight: sent.props,
        }
    }

    /// What the next tick must still read of this one's writes: the nodes made that `base` does not hold, the nodes
    /// whose place or children differ from `base`'s, and the properties set on the nodes `base` holds, on top of
    /// what earlier in-flight transactions wrote.
    pub fn sent(&self, base: &TreeMirror) -> SentWrites {
        let nodes: Vec<(NodeId, NodeRecord)> = self
            .overlay
            .iter()
            .filter_map(|(id, entry)| {
                let record = entry.as_ref()?;
                let moved = base
                    .node(*id)
                    .is_none_or(|held| held.parent != record.parent || held.children != record.children);
                moved.then(|| (*id, record.clone()))
            })
            .collect();
        let held = nodes
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| base.node(*id).is_some())
            .collect();
        let mut props = self.in_flight.clone();
        for op in &self.ops {
            if let TxOp::Set { node, key, value, .. } = op
                && base.node(*node).is_some()
            {
                props.entry(*node).or_default().insert(key.clone(), value.clone());
            }
        }
        SentWrites { nodes, held, props }
    }

    /// Brings what the builder holds up to date with `base` at the start of a tick.
    ///
    /// A node the builder holds a copy of (one a sent transaction moved, or one this builder has pending writes on) is
    /// a copy as of the tick that made it. The compositor writes properties of its own on such a node (`decoration`,
    /// `focused`, a window's size), and a read of the copy must show them, so each property comes from the mirror. The
    /// exceptions are a property the plugin wrote that the compositor has not taken yet (in a transaction in flight or
    /// in a pending op), which keeps the plugin's value, and a reference to a node this builder destroyed, which stays
    /// nil as `destroy` left it. A child the compositor destroyed is gone from the list. A carried node's place and
    /// children stay as the plugin left them until the mirror holds the same.
    pub fn refresh(&mut self, base: &TreeMirror) {
        // A node the mirror held and no longer does was destroyed by the compositor.
        let gone: Vec<NodeId> = self
            .held
            .iter()
            .copied()
            .filter(|id| base.node(*id).is_none())
            .collect();
        for id in &gone {
            self.overlay.remove(id);
        }
        self.seeds.retain(|id| !gone.contains(id));
        self.held.retain(|id| !gone.contains(id));
        let exists = |overlay: &BTreeMap<NodeId, Option<NodeRecord>>, id: NodeId| match overlay.get(&id) {
            Some(entry) => entry.is_some(),
            None => base.node(id).is_some(),
        };
        let updates: Vec<(NodeId, Vec<NodeId>)> = self
            .seeds
            .iter()
            .filter_map(|id| {
                let record = self.overlay.get(id)?.as_ref()?;
                let kept = record
                    .children
                    .iter()
                    .copied()
                    .filter(|c| exists(&self.overlay, *c))
                    .collect();
                Some((*id, kept))
            })
            .collect();
        for (id, children) in updates {
            if let Some(Some(record)) = self.overlay.get_mut(&id) {
                record.children = children;
            }
        }
        self.rebase_props(base);
    }

    /// Reads the properties of every copy the overlay holds of a node the mirror holds from the mirror, but for the
    /// ones the plugin wrote and the compositor has not taken (see [`refresh`](Self::refresh)).
    fn rebase_props(&mut self, base: &TreeMirror) {
        let destroyed: Vec<NodeId> = self
            .overlay
            .iter()
            .filter(|(_, entry)| entry.is_none())
            .map(|(id, _)| *id)
            .collect();
        let mut pending: BTreeMap<NodeId, Vec<&str>> = BTreeMap::new();
        for op in &self.ops {
            if let TxOp::Set { node, key, .. } = op {
                pending.entry(*node).or_default().push(key);
            }
        }
        let written = |id: NodeId, key: &str| {
            pending.get(&id).is_some_and(|keys| keys.contains(&key))
                || self.in_flight.get(&id).is_some_and(|props| props.contains_key(key))
        };
        let nil = MirrorValue::Node(NIL);
        for (id, entry) in &mut self.overlay {
            let (Some(record), Some(held)) = (entry.as_mut(), base.node(*id)) else {
                continue;
            };
            for (key, value) in &held.props {
                if written(*id, key) {
                    continue;
                }
                let value = match value {
                    MirrorValue::Node(target) if destroyed.contains(target) => &nil,
                    other => other,
                };
                if record.props.get(key) != Some(value) {
                    record.props.insert(key.clone(), value.clone());
                }
            }
            record
                .props
                .retain(|key, _| held.props.contains_key(key) || written(*id, key));
        }
    }

    /// Forgets that a transaction in flight wrote `key` on `node`: the write was refused and will not be sent again, so
    /// a read must show what the mirror holds and not a value the compositor never took. The next
    /// [`refresh`](Self::refresh) brings a carried copy of the node back to the mirror's value too.
    pub fn forget_write(&mut self, node: NodeId, key: &str) {
        if let Some(props) = self.in_flight.get_mut(&node) {
            props.remove(key);
            if props.is_empty() {
                self.in_flight.remove(&node);
            }
        }
    }

    /// Every transaction sent has been answered and none waits to be sent again: the mirror says what is so. The
    /// in-flight properties go, and so do the carried nodes: the mirror holds what came, and what did not (a
    /// refused transaction) never will. A node this tick has pending ops on stays, with what those ops wrote.
    pub fn settle(&mut self) {
        self.in_flight.clear();
        let mut named: Vec<NodeId> = Vec::new();
        for op in &self.ops {
            match op {
                TxOp::New { id, .. } => named.push(*id),
                TxOp::Set { node, .. } | TxOp::Destroy { node } | TxOp::Call { node, .. } => named.push(*node),
                TxOp::Insert { node, parent, .. } => named.extend([*node, *parent]),
            }
        }
        self.held.clear();
        for id in std::mem::take(&mut self.seeds) {
            if !named.contains(&id) {
                self.overlay.remove(&id);
            }
        }
    }

    /// The node as this tick sees it, against the mirror the tick started from.
    pub fn node<'a>(&'a self, base: &'a TreeMirror, id: NodeId) -> Option<&'a NodeRecord> {
        match self.overlay.get(&id) {
            Some(entry) => entry.as_ref(),
            None => base.node(id),
        }
    }

    /// A property as this tick sees it.
    pub fn get<'a>(&'a self, base: &'a TreeMirror, id: NodeId, key: &str) -> Option<&'a MirrorValue> {
        let record = self.node(base, id)?;
        if !self.overlay.contains_key(&id)
            && let Some(value) = self.in_flight.get(&id).and_then(|props| props.get(key))
        {
            return Some(value);
        }
        record.props.get(key)
    }

    /// The children of a node as this tick sees them, in order.
    pub fn children<'a>(&'a self, base: &'a TreeMirror, id: NodeId) -> Option<&'a [NodeId]> {
        self.node(base, id).map(|record| record.children.as_slice())
    }

    /// Copy a node into the overlay on first write, so the base is never touched.
    fn touch(&mut self, base: &TreeMirror, id: NodeId) -> Option<&mut NodeRecord> {
        if let std::collections::btree_map::Entry::Vacant(slot) = self.overlay.entry(id) {
            let mut record = base.node(id)?.clone();
            if let Some(props) = self.in_flight.get(&id) {
                record
                    .props
                    .extend(props.iter().map(|(key, value)| (key.clone(), value.clone())));
            }
            slot.insert(Some(record));
        }
        self.overlay.get_mut(&id)?.as_mut()
    }

    fn require(&self, base: &TreeMirror, id: NodeId) -> Result<(), TxError> {
        self.node(base, id).map(|_| ()).ok_or(TxError::UnknownNode(id))
    }

    /// Create a node with a pre-allocated id.
    pub fn new_node(&mut self, base: &TreeMirror, id: NodeId, class: &str) -> Result<(), TxError> {
        if self.node(base, id).is_some() || self.overlay.contains_key(&id) {
            return Err(TxError::Exists(id));
        }
        self.overlay.insert(
            id,
            Some(NodeRecord {
                class: class.to_owned(),
                ..NodeRecord::default()
            }),
        );
        self.ops.push(TxOp::New {
            id,
            class: wire_class(class),
        });
        Ok(())
    }

    /// Set a property. `seconds` and `samples` describe an animated set; `None` is instant.
    pub fn set(
        &mut self,
        base: &TreeMirror,
        node: NodeId,
        key: &str,
        value: MirrorValue,
        seconds: Option<f64>,
        samples: Option<Vec<f64>>,
    ) -> Result<(), TxError> {
        let animation = TxAnimation {
            seconds,
            samples,
            ..TxAnimation::default()
        };
        self.set_animated(base, node, key, value, animation)
    }

    /// Set a property as `animation` says: a duration and a curve, and optionally a delay and the `tween` node that
    /// drives the track once it plays. A `width` or a `height` is whole pixels ([`whole_size`]): the compositor refuses a
    /// fraction, so the value that is sent, and that later reads of this tick see, is the rounded one.
    pub fn set_animated(
        &mut self,
        base: &TreeMirror,
        node: NodeId,
        key: &str,
        value: MirrorValue,
        animation: TxAnimation,
    ) -> Result<(), TxError> {
        let value = whole_size(key, value);
        let record = self.touch(base, node).ok_or(TxError::UnknownNode(node))?;
        record.props.insert(key.to_owned(), value.clone());
        self.ops.push(TxOp::Set {
            node,
            key: key.to_owned(),
            value,
            seconds: animation.seconds,
            delay: animation.delay,
            tween: animation.tween,
            samples: animation.samples,
        });
        Ok(())
    }

    /// Insert `node` under `parent` at `index`, moving it from its current parent.
    pub fn insert(&mut self, base: &TreeMirror, node: NodeId, parent: NodeId, index: i64) -> Result<(), TxError> {
        self.require(base, node)?;
        self.require(base, parent)?;
        if node == base.root() {
            return Err(TxError::Root(node));
        }
        if self.is_ancestor_or_self(base, node, parent) {
            return Err(TxError::Cycle(node));
        }
        if let Some(old) = self.node(base, node).map(|r| r.parent)
            && old != NIL
            && let Some(record) = self.touch(base, old)
        {
            record.children.retain(|child| *child != node);
        }
        if let Some(record) = self.touch(base, node) {
            record.parent = parent;
        }
        if let Some(record) = self.touch(base, parent) {
            let at = usize::try_from(index).map_or(record.children.len(), |i| i.min(record.children.len()));
            record.children.insert(at, node);
        }
        self.ops.push(TxOp::Insert { node, parent, index });
        Ok(())
    }

    fn is_ancestor_or_self(&self, base: &TreeMirror, ancestor: NodeId, mut id: NodeId) -> bool {
        while id != NIL {
            if id == ancestor {
                return true;
            }
            id = self.node(base, id).map_or(NIL, |r| r.parent);
        }
        false
    }

    /// Destroy a node and its subtree. Returns the ids removed beneath it and the stored node
    /// references that became nil because their target went (section 3.4 of the design). The
    /// compositor clears the same references and says so in its next batch, so the nil writes
    /// stay local to this tick and are not sent as ops.
    pub fn destroy(&mut self, base: &TreeMirror, node: NodeId) -> Result<Destroyed, TxError> {
        self.require(base, node)?;
        if node == base.root() {
            return Err(TxError::Root(node));
        }
        let mut subtree = Vec::new();
        let mut pending = vec![node];
        while let Some(id) = pending.pop() {
            if let Some(record) = self.node(base, id) {
                pending.extend(record.children.iter().copied());
            }
            subtree.push(id);
        }
        let parent = self.node(base, node).map_or(NIL, |r| r.parent);
        if parent != NIL
            && let Some(record) = self.touch(base, parent)
        {
            record.children.retain(|child| *child != node);
        }
        for id in &subtree {
            self.overlay.insert(*id, None);
        }
        let cleared = self.clear_references_to(base, &subtree);
        self.ops.push(TxOp::Destroy { node });
        Ok(Destroyed {
            removed: subtree.into_iter().filter(|id| *id != node).collect(),
            cleared,
        })
    }

    /// Sets every node reference that points into `gone` to nil, for this tick's reads. Returns
    /// the holder and key of each, holders in id order and keys in name order. A holder that is
    /// itself gone is skipped.
    fn clear_references_to(&mut self, base: &TreeMirror, gone: &[NodeId]) -> Vec<(NodeId, String)> {
        let dangling = |record: &NodeRecord| {
            record
                .props
                .iter()
                .filter(|(_, value)| matches!(value, MirrorValue::Node(target) if gone.contains(target)))
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>()
        };
        let mut holders: BTreeMap<NodeId, Vec<String>> = BTreeMap::new();
        for (id, record) in base.nodes.iter().filter(|(id, _)| !self.overlay.contains_key(*id)) {
            let keys = dangling(record);
            if !keys.is_empty() {
                holders.insert(*id, keys);
            }
        }
        for (id, entry) in &self.overlay {
            let keys = entry.as_ref().map(dangling).unwrap_or_default();
            if !keys.is_empty() {
                holders.insert(*id, keys);
            }
        }
        let mut cleared = Vec::new();
        for (holder, keys) in holders {
            for key in keys {
                if let Some(record) = self.touch(base, holder) {
                    record.props.insert(key.clone(), MirrorValue::Node(NIL));
                    cleared.push((holder, key));
                }
            }
        }
        cleared
    }

    /// Call a method on a node. The answer arrives later, by token.
    pub fn call(
        &mut self,
        base: &TreeMirror,
        node: NodeId,
        method: &str,
        args: Vec<u8>,
        token: u64,
        text: SecretText,
    ) -> Result<(), TxError> {
        self.require(base, node)?;
        self.ops.push(TxOp::Call {
            node,
            method: method.to_owned(),
            args,
            token,
            text,
        });
        Ok(())
    }

    pub fn ops(&self) -> &[TxOp] {
        &self.ops
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// The transaction for these writes, stamped with the serial of the mirror `base`, which
    /// must be the mirror this tick started from.
    pub fn into_transaction(self, base: &TreeMirror, serial: u64) -> TreeTx {
        TreeTx {
            base_serial: base.serial(),
            serial,
            ops: self.ops,
        }
    }
}

/// The value a write of `key` goes as. The compositor takes a node's `width` and `height` as whole, non-negative numbers and
/// refuses a transaction that carries any other (`bad-value`), and a plugin works in doubles (`1000 / 3`), so the one place that
/// builds the write rounds a size to the nearest whole number (a half goes up, as `Math.round` does) and a negative one to 0. A
/// position is left as written, because the compositor takes a fraction there, and a number that is not finite is left for the
/// compositor to refuse as it does.
fn whole_size(key: &str, value: MirrorValue) -> MirrorValue {
    match value {
        MirrorValue::Double(amount) if matches!(key, "width" | "height") && amount.is_finite() => {
            MirrorValue::Double((amount + 0.5).floor().max(0.0))
        }
        other => other,
    }
}

#[cfg(test)]
mod class_name_tests {
    use super::{class_name, wire_class};

    #[test]
    fn a_wire_class_is_the_plugins_capitalised_name() {
        assert_eq!(class_name("seat"), "Seat");
        assert_eq!(class_name("node"), "Node");
        assert_eq!(class_name("View"), "View");
    }

    #[test]
    fn a_plugin_class_is_sent_by_its_schema_name() {
        assert_eq!(wire_class("Screen"), "screen");
        assert_eq!(wire_class("Node"), "node");
        assert_eq!(class_name(&wire_class("Workspace")), "Workspace");
    }
}
