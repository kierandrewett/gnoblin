//! The owner-socket tree client for gnoblin-xr.
//!
//! [`TreeClient::connect`] handshakes with the owner socket, attaches to the `tree`
//! namespace at version 1 and reads the snapshot into an [`xr_scene::TreeView`].
//! [`TreeClient::poll`] applies the `changes` batches that have arrived since.
//!
//! The model keeps only what the planner reads: the node graph, the transform and
//! visibility properties, and the View and camera fields. Other properties are ignored.
//! The wire gives rotation in radians and the model holds degrees, which is what
//! `xr-scene` reads. The protocol's `stereo` becomes [`CameraProjection::Stereo`].
//! A projection of `perspective` becomes [`CameraProjection::Orthographic`]: it is not
//! `stereo`, and `xr-scene` has no perspective projection of its own.
//! [`TreeClient::connect_recording`] writes every frame it receives to a file, and [`replay`] serves such a file back
//! to a client one change batch at a time: a recorded stream is a test input that no compositor has to produce again.
//! A camera's `metres` defaults to `0.001`, as the schema does, and its stereo rig (`ipd`, `fov` and the four `fov_*`
//! angles) to the schema's defaults. A View's `camera` reference is kept: a View that names a stereo camera is a
//! projection layer.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use gnoblin_client::{Client, UnixTransport};
use gnoblin_proto::tree::tree::{
    AttachArgs, AttachedPayload, ChangesPayload, ReplyPayload, SnapshotPayload, TransactArgs,
};
use gnoblin_proto::tree::{change, op, snapshot_node};
use gnoblin_proto::{Envelope, IPC_VERSION, Kind, LENGTH_PREFIX_LEN, MAX_FRAME_LEN, Version, read_frame, write_frame};
use xr_scene::{CameraProjection, Class, NodeId, Rig, TreeNode, TreeView};

pub mod replay;

/// The owner socket namespace the tree lives in.
pub const NAMESPACE: &str = "tree";

const ATTACH_VERSION: u64 = 1;
/// The extension reads the tree beside the plugin and never holds it: the owner refuses a second holder
/// (`plugin-already-attached`), and an observer may still create its seat and send pointer input.
const ATTACH_MODE: &str = "observer";
const FIRST_REQUEST_ID: u64 = 1;
/// The parent id the wire uses for "no parent": a root.
const NIL: u64 = 0;
const READ_WAIT: Duration = Duration::from_millis(1);
const WRITE_WAIT: Duration = Duration::from_secs(5);
const CONNECT_WAIT: Duration = Duration::from_secs(5);
/// The schema default for a camera's `metres`.
const CAMERA_METRES: f64 = 0.001;
/// How long a transaction waits for the owner to answer it.
const REPLY_WAIT: Duration = Duration::from_secs(5);

/// An owner transaction the compositor applied, with the serial it applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    /// The serial of the transaction, as the owner recorded it.
    pub serial: u64,
}

/// A value the extension writes with [`TreeClient::set_values`]: the kinds the extension's own writes need.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A `double` property.
    Double(f64),
    /// A `list<double>` property.
    Doubles(Vec<f64>),
    /// A `uint` property.
    Uint(u64),
    /// A `bool` property.
    Bool(bool),
    /// A `string` property.
    Text(String),
}

/// The wire form of one `set` of `key` on `node`.
fn set_op(node: NodeId, key: &str, value: &Value) -> op::Properties {
    let base = op::Properties {
        kind: "set".to_owned(),
        node,
        key: key.to_owned(),
        ..Default::default()
    };
    match value {
        Value::Double(number) => op::Properties {
            value_kind: "double".to_owned(),
            value_double: *number,
            ..base
        },
        Value::Doubles(numbers) => op::Properties {
            value_kind: "list_double".to_owned(),
            value_list: numbers.clone(),
            ..base
        },
        Value::Uint(number) => op::Properties {
            value_kind: "uint".to_owned(),
            value_uint: *number,
            ..base
        },
        Value::Bool(flag) => op::Properties {
            value_kind: "bool".to_owned(),
            value_bool: *flag,
            ..base
        },
        Value::Text(text) => op::Properties {
            value_kind: "text".to_owned(),
            value_text: text.clone(),
            ..base
        },
    }
}

/// One pointer event the owner delivers on a seat's pointer. `node` is the window the pointer is
/// over, `seat` the seat node, and `x`, `y` are the pixel coordinates within that window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerInput {
    /// The pointer moved over `node` to `(x, y)`.
    Motion { seat: NodeId, node: NodeId, x: f64, y: f64 },
    /// A button changed: `pressed` is `true` for a press and `false` for a release.
    Button {
        seat: NodeId,
        node: NodeId,
        x: f64,
        y: f64,
        button: u64,
        pressed: bool,
    },
    /// A scroll of `(dx, dy)` at `(x, y)`.
    Scroll {
        seat: NodeId,
        node: NodeId,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    /// The pointer left `node`.
    Leave { seat: NodeId, node: NodeId },
}

/// The wire form of one pointer input, an owner-only `input` op.
fn input_op(input: &PointerInput) -> op::Properties {
    let base = |seat: NodeId, node: NodeId, kind: &str| op::Properties {
        kind: "input".to_owned(),
        input_kind: kind.to_owned(),
        seat,
        node,
        ..Default::default()
    };
    match *input {
        PointerInput::Motion { seat, node, x, y } => op::Properties {
            x,
            y,
            ..base(seat, node, "motion")
        },
        PointerInput::Button {
            seat,
            node,
            x,
            y,
            button,
            pressed,
        } => op::Properties {
            x,
            y,
            button,
            state: u64::from(pressed),
            ..base(seat, node, "button")
        },
        PointerInput::Scroll {
            seat,
            node,
            x,
            y,
            dx,
            dy,
        } => op::Properties {
            x,
            y,
            dx,
            dy,
            ..base(seat, node, "scroll")
        },
        PointerInput::Leave { seat, node } => base(seat, node, "leave"),
    }
}

/// Reads the owner's answer to a transaction: the applied serial, or the refusal.
fn transact_reply(envelope: Envelope) -> Result<Reply, TreeError> {
    if let Some(Kind::Error(_)) = envelope.kind {
        return Err(TreeError::Refused {
            member: envelope.member.clone(),
            code: envelope.error_code().unwrap_or("unknown").to_owned(),
        });
    }
    let payload = envelope
        .payload_as::<ReplyPayload>()
        .ok_or_else(|| undecodable("transact"))?;
    if !payload.applied {
        return Err(TreeError::Refused {
            member: "transact".to_owned(),
            code: payload.code,
        });
    }
    Ok(Reply { serial: payload.serial })
}

/// Why the tree client stopped.
#[derive(Debug)]
pub enum TreeError {
    /// The socket could not be reached, or the handshake failed.
    Connect(String),
    /// The compositor refused a request with an error code, such as `not-owner`.
    Refused { member: String, code: String },
    /// The compositor sent something the model cannot apply.
    Protocol(String),
    /// The compositor closed the socket.
    Closed,
    /// The snapshot did not arrive in time.
    Timeout,
    /// A socket read or write failed.
    Io(io::Error),
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(message) => write!(f, "cannot connect to the owner socket: {message}"),
            Self::Refused { member, code } => write!(f, "the compositor refused tree {member}: {code}"),
            Self::Protocol(message) => write!(f, "tree protocol error: {message}"),
            Self::Closed => write!(f, "the compositor closed the owner socket"),
            Self::Timeout => write!(f, "the tree snapshot did not arrive in time"),
            Self::Io(error) => write!(f, "owner socket i/o failed: {error}"),
        }
    }
}

impl std::error::Error for TreeError {}

/// An attached tree: the socket, the snapshot's model and the serial it is at.
pub struct TreeClient {
    stream: UnixStream,
    inbox: Vec<u8>,
    attached: bool,
    snapshot_done: bool,
    pending_nodes: Vec<snapshot_node::Properties>,
    serial: u64,
    model: TreeView,
    /// Each node's parent id, `NIL` for a root. `TreeView` does not store it.
    parents: BTreeMap<NodeId, NodeId>,
    /// The owner epoch the attach reply carried. Node ids the owner allocates start with it.
    epoch: u64,
    /// The request id the next request takes. The attach used `FIRST_REQUEST_ID`.
    next_request_id: u64,
    /// The transaction counter the next transaction takes, monotone per connection.
    tx_serial: u64,
    /// The low 32 bits of the next node id this client allocates, after the epoch.
    next_node: u64,
    /// Where every frame received is also written, as it arrived, for [`replay`].
    recording: Option<File>,
}

impl TreeClient {
    /// Connects to the owner socket at `path`, attaches and reads the snapshot.
    ///
    /// # Errors
    ///
    /// The socket is unreachable or the handshake fails ([`TreeError::Connect`]); the
    /// compositor refuses the attach, such as `not-owner` or `plugin-already-attached`
    /// ([`TreeError::Refused`]); or the snapshot does not complete in time.
    pub fn connect(path: &Path) -> Result<Self, TreeError> {
        Self::connect_with(path, None)
    }

    /// As [`TreeClient::connect`], and writes every frame the owner sends, from the attach reply on, to `recording`
    /// in the order it arrived. The file is what [`replay`] reads.
    ///
    /// # Errors
    ///
    /// The same as [`TreeClient::connect`], and the file cannot be created ([`TreeError::Io`]).
    pub fn connect_recording(path: &Path, recording: &Path) -> Result<Self, TreeError> {
        let file = File::create(recording).map_err(TreeError::Io)?;
        Self::connect_with(path, Some(file))
    }

    fn connect_with(path: &Path, recording: Option<File>) -> Result<Self, TreeError> {
        let transport =
            UnixTransport::connect(path).map_err(|error| TreeError::Connect(format!("{}: {error}", path.display())))?;
        let client = Client::connect(transport, Version::new(IPC_VERSION.0, IPC_VERSION.1, IPC_VERSION.2))
            .map_err(|error| TreeError::Connect(error.to_string()))?;
        let stream = client
            .into_inner()
            .into_stream()
            .map_err(|error| TreeError::Connect(error.to_string()))?;
        Self::attach(stream, recording)
    }

    /// Attaches over a socket whose handshake is already done, and reads the snapshot.
    ///
    /// # Errors
    ///
    /// The same as [`TreeClient::connect`], without the connect step.
    pub fn from_stream(stream: UnixStream) -> Result<Self, TreeError> {
        Self::attach(stream, None)
    }

    fn attach(stream: UnixStream, recording: Option<File>) -> Result<Self, TreeError> {
        stream.set_read_timeout(Some(READ_WAIT)).map_err(TreeError::Io)?;
        stream.set_write_timeout(Some(WRITE_WAIT)).map_err(TreeError::Io)?;
        let mut client = Self {
            stream,
            inbox: Vec::new(),
            attached: false,
            snapshot_done: false,
            pending_nodes: Vec::new(),
            serial: 0,
            model: TreeView::default(),
            parents: BTreeMap::new(),
            epoch: 0,
            next_request_id: FIRST_REQUEST_ID + 1,
            tx_serial: 0,
            next_node: 0,
            recording,
        };
        client.send(&Envelope::request_message(
            NAMESPACE,
            "attach",
            FIRST_REQUEST_ID,
            &AttachArgs {
                version: ATTACH_VERSION,
                mode: ATTACH_MODE.to_owned(),
            },
        ))?;
        let deadline = Instant::now() + CONNECT_WAIT;
        // One envelope at a time: a change that follows the snapshot stays queued for `poll`.
        while !(client.attached && client.snapshot_done) {
            if Instant::now() >= deadline {
                return Err(TreeError::Timeout);
            }
            match client.next_envelope()? {
                Some(envelope) => {
                    client.handle(envelope)?;
                }
                None => {
                    client.fill()?;
                }
            }
        }
        Ok(client)
    }

    /// Reads what has arrived since the last call and applies it. Returns `true` when the
    /// model changed. Nothing arriving is `Ok(false)`.
    ///
    /// # Errors
    ///
    /// The socket closed ([`TreeError::Closed`]), a read failed, or a message cannot be
    /// applied: a serial gap, an unknown node, or an undecodable payload.
    pub fn poll(&mut self) -> Result<bool, TreeError> {
        let mut changed = false;
        loop {
            while let Some(envelope) = self.next_envelope()? {
                changed |= self.handle(envelope)?;
            }
            if !self.fill()? {
                return Ok(changed);
            }
        }
    }

    /// The tree as the planner reads it.
    #[must_use]
    pub fn model(&self) -> &TreeView {
        &self.model
    }

    /// The id of the first camera node named `name` in tree order, if the model has one.
    #[must_use]
    pub fn camera_named(&self, name: &str) -> Option<NodeId> {
        fn find(model: &TreeView, ids: &[NodeId], name: &str) -> Option<NodeId> {
            ids.iter().find_map(|id| {
                let node = model.nodes.get(id)?;
                if matches!(node.class, Class::Camera { .. }) && node.name.as_deref() == Some(name) {
                    return Some(*id);
                }
                find(model, &node.children, name)
            })
        }
        find(&self.model, &self.model.roots, name)
    }

    /// The id of the seat node named `name`, if the model has one.
    #[must_use]
    pub fn seat_named(&self, name: &str) -> Option<NodeId> {
        self.model
            .nodes
            .values()
            .find(|node| matches!(node.class, Class::Seat) && node.name.as_deref() == Some(name))
            .map(|node| node.id)
    }

    /// Creates a seat node named `name` in one owner transaction and returns its id.
    ///
    /// # Errors
    ///
    /// The owner refuses the transaction, such as `not-owner` ([`TreeError::Refused`]).
    pub fn create_seat(&mut self, name: &str) -> Result<NodeId, TreeError> {
        self.create("seat", &[("name", Value::Text(name.to_owned()))])
    }

    /// Creates a `controller` node with `values` in one owner transaction and returns its id, so a reader never sees a
    /// controller without its hand. The owner lets an observer make controllers and write their values.
    ///
    /// # Errors
    ///
    /// The owner refuses the transaction, such as `not-owner` or `not-finite` ([`TreeError::Refused`]).
    pub fn create_controller(&mut self, values: &[(&str, Value)]) -> Result<NodeId, TreeError> {
        self.create("controller", values)
    }

    /// A node of `class` with `values`, in one transaction. It has no parent.
    fn create(&mut self, class: &str, values: &[(&str, Value)]) -> Result<NodeId, TreeError> {
        let node = self.allocate_node_id();
        let mut ops = vec![op::Properties {
            kind: "new".to_owned(),
            class: class.to_owned(),
            id: node,
            ..Default::default()
        }];
        ops.extend(values.iter().map(|(key, value)| set_op(node, key, value)));
        self.transact(ops)?;
        Ok(node)
    }

    /// Destroys `node`, a seat or a controller this connection made, in one owner transaction, and drops it from the
    /// model, so a seat made again by the same name is a new one.
    ///
    /// # Errors
    ///
    /// The owner refuses the transaction ([`TreeError::Refused`]), or the socket fails.
    pub fn destroy_node(&mut self, node: NodeId) -> Result<(), TreeError> {
        self.transact(vec![op::Properties {
            kind: "destroy".to_owned(),
            node,
            ..Default::default()
        }])?;
        self.detach(node);
        self.model.nodes.remove(&node);
        self.parents.remove(&node);
        Ok(())
    }

    /// Sends one pointer input to the owner, which delivers it on the named seat.
    ///
    /// # Errors
    ///
    /// The owner refuses the transaction ([`TreeError::Refused`]), or the socket fails.
    pub fn send_input(&mut self, input: &PointerInput) -> Result<(), TreeError> {
        self.transact(vec![input_op(input)])?;
        Ok(())
    }

    /// Writes `values` on `node` in one owner transaction, so a reader sees all of them or none.
    ///
    /// # Errors
    ///
    /// The owner refuses the transaction ([`TreeError::Refused`]), such as `not-finite` for a number that is not
    /// finite or `rate-limited` for writes that come too fast, or the socket fails.
    pub fn set_values(&mut self, node: NodeId, values: &[(&str, Value)]) -> Result<Reply, TreeError> {
        self.transact(values.iter().map(|(key, value)| set_op(node, key, value)).collect())
    }

    /// Writes the values of several nodes in one owner transaction, so a reader sees all of them or none: the two hands
    /// of a frame, for one.
    ///
    /// # Errors
    ///
    /// As [`TreeClient::set_values`].
    pub fn set_nodes(&mut self, writes: &[(NodeId, &[(&str, Value)])]) -> Result<Reply, TreeError> {
        self.transact(
            writes
                .iter()
                .flat_map(|(node, values)| values.iter().map(|(key, value)| set_op(*node, key, value)))
                .collect(),
        )
    }

    /// Applies one owner transaction. It returns once the owner answers, and any change
    /// batches that arrive before the answer are applied to the model.
    ///
    /// # Errors
    ///
    /// The owner refuses the transaction or does not apply it ([`TreeError::Refused`], with
    /// the owner's code), the answer does not arrive in time, or the socket fails.
    pub fn transact(&mut self, ops: Vec<op::Properties>) -> Result<Reply, TreeError> {
        self.tx_serial += 1;
        let serial = self.tx_serial;
        let request_id = self.next_request_id;
        self.next_request_id += 1;
        self.send(&Envelope::request_message(
            NAMESPACE,
            "transact",
            request_id,
            &TransactArgs {
                base_serial: self.serial,
                serial,
                ops,
            },
        ))?;
        let deadline = Instant::now() + REPLY_WAIT;
        loop {
            if Instant::now() >= deadline {
                return Err(TreeError::Timeout);
            }
            match self.next_envelope()? {
                Some(envelope)
                    if envelope.request_id == request_id
                        && matches!(envelope.kind, Some(Kind::Reply(_) | Kind::Error(_))) =>
                {
                    return transact_reply(envelope);
                }
                Some(envelope) => {
                    self.handle(envelope)?;
                }
                None => {
                    self.fill()?;
                }
            }
        }
    }

    /// The next node id this client allocates: the owner epoch above a counter.
    fn allocate_node_id(&mut self) -> NodeId {
        self.next_node += 1;
        (self.epoch << 32) | self.next_node
    }

    fn send(&mut self, envelope: &Envelope) -> Result<(), TreeError> {
        write_frame(&mut self.stream, envelope)
            .map_err(|error| TreeError::Protocol(format!("writing to the tree socket: {error}")))
    }

    /// Reads whatever bytes are waiting. `Ok(false)` means nothing arrived before the read timed out.
    fn fill(&mut self) -> Result<bool, TreeError> {
        let mut chunk = [0u8; 4096];
        match self.stream.read(&mut chunk) {
            Ok(0) => Err(TreeError::Closed),
            Ok(read) => {
                self.inbox.extend_from_slice(&chunk[..read]);
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(TreeError::Io(error)),
        }
    }

    /// Takes the next complete frame out of the inbox, if one has fully arrived.
    fn next_envelope(&mut self) -> Result<Option<Envelope>, TreeError> {
        let Some(prefix) = self.inbox.first_chunk::<LENGTH_PREFIX_LEN>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes(*prefix) as usize;
        if len > MAX_FRAME_LEN {
            return Err(TreeError::Protocol(format!(
                "a tree frame of {len} bytes is over the {MAX_FRAME_LEN} byte limit"
            )));
        }
        let total = LENGTH_PREFIX_LEN + len;
        if self.inbox.len() < total {
            return Ok(None);
        }
        let frame: Vec<u8> = self.inbox.drain(..total).collect();
        if let Some(recording) = &mut self.recording {
            recording.write_all(&frame).map_err(TreeError::Io)?;
        }
        match read_frame(&mut frame.as_slice()) {
            Ok(Some(envelope)) => Ok(Some(envelope)),
            Ok(None) => Err(TreeError::Protocol("an empty tree frame".to_owned())),
            Err(error) => Err(TreeError::Protocol(format!("a tree frame does not decode: {error}"))),
        }
    }

    /// Applies one envelope. Returns `true` when the model changed.
    fn handle(&mut self, envelope: Envelope) -> Result<bool, TreeError> {
        if envelope.namespace != NAMESPACE {
            return Err(TreeError::Protocol(format!(
                "a message on the {} namespace came over the tree socket",
                envelope.namespace
            )));
        }
        let member = envelope.member.clone();
        match (&envelope.kind, member.as_str()) {
            (Some(Kind::Error(_)), _) => Err(TreeError::Refused {
                member: member.clone(),
                code: envelope.error_code().unwrap_or("unknown").to_owned(),
            }),
            (Some(Kind::Reply(_)), "attach") => {
                let attached = envelope
                    .payload_as::<AttachedPayload>()
                    .ok_or_else(|| undecodable(&member))?;
                self.epoch = attached.epoch;
                self.attached = true;
                Ok(false)
            }
            (Some(Kind::Event(_)), "snapshot") => {
                let payload = envelope
                    .payload_as::<SnapshotPayload>()
                    .ok_or_else(|| undecodable(&member))?;
                self.pending_nodes.extend(payload.nodes);
                if !payload.last {
                    return Ok(false);
                }
                let nodes = std::mem::take(&mut self.pending_nodes);
                self.load(payload.serial, &nodes)?;
                self.snapshot_done = true;
                Ok(true)
            }
            (Some(Kind::Event(_)), "changes") => {
                if !self.snapshot_done {
                    return Err(TreeError::Protocol(
                        "tree changes arrived before the snapshot was complete".to_owned(),
                    ));
                }
                let payload = envelope
                    .payload_as::<ChangesPayload>()
                    .ok_or_else(|| undecodable(&member))?;
                self.apply_batch(payload.serial, &payload.changes)
            }
            _ => Err(TreeError::Protocol(format!(
                "an unexpected tree message {member} came over the tree socket"
            ))),
        }
    }

    /// Replaces the model with the snapshot. Children are ordered by their index, then id.
    fn load(&mut self, serial: u64, nodes: &[snapshot_node::Properties]) -> Result<(), TreeError> {
        let mut model = TreeView::default();
        let mut parents = BTreeMap::new();
        for node in nodes {
            let mut tree_node = new_node(node.id, &node.class);
            for prop in &node.props {
                set_prop(&mut tree_node, prop)?;
            }
            if model.nodes.insert(node.id, tree_node).is_some() {
                return Err(TreeError::Protocol(format!(
                    "the snapshot lists node {} twice",
                    node.id
                )));
            }
            parents.insert(node.id, node.parent);
        }
        let mut placed: Vec<(u64, usize, NodeId)> = Vec::with_capacity(nodes.len());
        for node in nodes {
            if node.parent != NIL && !model.nodes.contains_key(&node.parent) {
                return Err(missing(node.parent));
            }
            placed.push((node.parent, index_of(node.index), node.id));
        }
        placed.sort_unstable();
        for (parent, _, id) in placed {
            if parent == NIL {
                model.roots.push(id);
            } else {
                model
                    .nodes
                    .get_mut(&parent)
                    .ok_or_else(|| missing(parent))?
                    .children
                    .push(id);
            }
        }
        self.model = model;
        self.parents = parents;
        self.serial = serial;
        Ok(())
    }

    /// Applies one `changes` batch. A batch at or below the current serial is already in the
    /// model and is ignored; a batch past the next serial is a gap, which is an error.
    fn apply_batch(&mut self, serial: u64, changes: &[change::Properties]) -> Result<bool, TreeError> {
        if serial <= self.serial {
            return Ok(false);
        }
        if serial != self.serial + 1 {
            return Err(TreeError::Protocol(format!(
                "tree changes jump from serial {} to {serial}",
                self.serial
            )));
        }
        for change in changes {
            self.apply_change(change)?;
        }
        self.serial = serial;
        Ok(true)
    }

    fn apply_change(&mut self, change: &change::Properties) -> Result<(), TreeError> {
        match change.kind.as_str() {
            "created" => {
                if self.model.nodes.contains_key(&change.node) {
                    return Err(TreeError::Protocol(format!(
                        "tree node {} was created twice",
                        change.node
                    )));
                }
                self.model.insert(new_node(change.node, &change.class));
                self.parents.insert(change.node, NIL);
                Ok(())
            }
            "parented" => self.reparent(change.node, change.parent, index_of(change.index)),
            "set" => {
                let node = self
                    .model
                    .nodes
                    .get_mut(&change.node)
                    .ok_or_else(|| missing(change.node))?;
                set_prop(node, change)
            }
            "destroyed" => {
                self.detach(change.node);
                for id in std::iter::once(change.node).chain(change.removed.iter().copied()) {
                    self.model.nodes.remove(&id);
                    self.parents.remove(&id);
                }
                Ok(())
            }
            other => Err(TreeError::Protocol(format!("an unknown tree change kind {other}"))),
        }
    }

    fn reparent(&mut self, id: NodeId, parent: NodeId, index: usize) -> Result<(), TreeError> {
        if !self.model.nodes.contains_key(&id) {
            return Err(missing(id));
        }
        if parent == id {
            return Err(TreeError::Protocol(format!("tree node {id} was parented to itself")));
        }
        if parent != NIL && !self.model.nodes.contains_key(&parent) {
            return Err(missing(parent));
        }
        self.detach(id);
        self.parents.insert(id, parent);
        let siblings = if parent == NIL {
            &mut self.model.roots
        } else {
            &mut self
                .model
                .nodes
                .get_mut(&parent)
                .ok_or_else(|| missing(parent))?
                .children
        };
        let at = index.min(siblings.len());
        siblings.insert(at, id);
        Ok(())
    }

    /// Removes `id` from its parent's children, or from the roots.
    fn detach(&mut self, id: NodeId) {
        let parent = self.parents.get(&id).copied().unwrap_or(NIL);
        if parent == NIL {
            self.model.roots.retain(|&root| root != id);
        } else if let Some(node) = self.model.nodes.get_mut(&parent) {
            node.children.retain(|&child| child != id);
        }
    }
}

fn undecodable(member: &str) -> TreeError {
    TreeError::Protocol(format!("the tree {member} payload does not decode"))
}

fn missing(id: NodeId) -> TreeError {
    TreeError::Protocol(format!("tree node {id} is not in the model"))
}

/// A wire index as a position. An index too large for `usize` sorts last.
fn index_of<T>(index: T) -> usize
where
    usize: TryFrom<T>,
{
    usize::try_from(index).unwrap_or(usize::MAX)
}

/// A new node of the schema class `class`, with the schema defaults.
fn new_node(id: NodeId, class: &str) -> TreeNode {
    match class {
        "node" => TreeNode::new(id, Class::Node),
        "view" => TreeNode::new(
            id,
            Class::View {
                source: None,
                camera: None,
                width: 0.0,
                height: 0.0,
            },
        ),
        "seat" => TreeNode::new(id, Class::Seat),
        "camera" => {
            let mut node = TreeNode::new(
                id,
                Class::Camera {
                    projection: CameraProjection::Orthographic,
                    rig: Rig::default(),
                },
            );
            node.metres = Some(CAMERA_METRES);
            node
        }
        _ => TreeNode::new(id, Class::Other),
    }
}

fn expect_kind(prop: &change::Properties, kind: &str) -> Result<(), TreeError> {
    if prop.value_kind == kind {
        Ok(())
    } else {
        Err(TreeError::Protocol(format!(
            "tree property {} carries {}, expected {kind}",
            prop.key, prop.value_kind
        )))
    }
}

/// Applies one property to `node`. Keys the planner does not read are ignored.
fn set_prop(node: &mut TreeNode, prop: &change::Properties) -> Result<(), TreeError> {
    match prop.key.as_str() {
        "name" => {
            expect_kind(prop, "text")?;
            node.name = (!prop.value_text.is_empty()).then(|| prop.value_text.clone());
        }
        "x" | "y" | "z" => {
            expect_kind(prop, "double")?;
            let axis = match prop.key.as_str() {
                "x" => 0,
                "y" => 1,
                _ => 2,
            };
            node.position[axis] = prop.value_double;
        }
        "rotation" => {
            expect_kind(prop, "list_double")?;
            let &[x, y, z] = prop.value_list.as_slice() else {
                return Err(TreeError::Protocol("tree rotation is not three angles".to_owned()));
            };
            node.rotation = [x.to_degrees(), y.to_degrees(), z.to_degrees()];
        }
        "layer_budget" => {
            expect_kind(prop, "uint")?;
            node.layer_budget = Some(prop.value_uint);
        }
        "focus" => {
            expect_kind(prop, "node")?;
            node.focus = (prop.value_node != NIL).then_some(prop.value_node);
        }
        "claimed" => {
            expect_kind(prop, "list_text")?;
            node.claimed.clone_from(&prop.value_texts);
        }
        "scale" => {
            expect_kind(prop, "list_double")?;
            node.scale = *prop
                .value_list
                .first()
                .ok_or_else(|| TreeError::Protocol("tree scale has no components".to_owned()))?;
        }
        "opacity" => {
            expect_kind(prop, "double")?;
            node.opacity = prop.value_double;
        }
        "visible" => {
            expect_kind(prop, "bool")?;
            node.visible = prop.value_bool;
        }
        "input" => {
            expect_kind(prop, "bool")?;
            node.input = prop.value_bool;
        }
        "metres" => {
            expect_kind(prop, "double")?;
            node.metres = Some(prop.value_double);
        }
        "width" => {
            expect_kind(prop, "double")?;
            if let Class::View { width, .. } = &mut node.class {
                *width = prop.value_double;
            }
        }
        "height" => {
            expect_kind(prop, "double")?;
            if let Class::View { height, .. } = &mut node.class {
                *height = prop.value_double;
            }
        }
        "source" => {
            expect_kind(prop, "node")?;
            if let Class::View { source, .. } = &mut node.class {
                *source = (prop.value_node != NIL).then_some(prop.value_node);
            }
        }
        "camera" => {
            expect_kind(prop, "node")?;
            if let Class::View { camera, .. } = &mut node.class {
                *camera = (prop.value_node != NIL).then_some(prop.value_node);
            }
        }
        "ipd" | "fov" | "fov_left" | "fov_right" | "fov_up" | "fov_down" => {
            expect_kind(prop, "double")?;
            if let Class::Camera { rig, .. } = &mut node.class {
                match prop.key.as_str() {
                    "ipd" => rig.ipd = prop.value_double,
                    "fov" => rig.fov_degrees = prop.value_double,
                    "fov_left" => rig.angles_degrees[0] = prop.value_double,
                    "fov_right" => rig.angles_degrees[1] = prop.value_double,
                    "fov_up" => rig.angles_degrees[2] = prop.value_double,
                    _ => rig.angles_degrees[3] = prop.value_double,
                }
            }
        }
        "projection" => {
            expect_kind(prop, "text")?;
            if let Class::Camera { projection, .. } = &mut node.class {
                *projection = match prop.value_text.as_str() {
                    "stereo" => CameraProjection::Stereo,
                    "orthographic" | "perspective" => CameraProjection::Orthographic,
                    other => {
                        return Err(TreeError::Protocol(format!("an unknown camera projection {other}")));
                    }
                };
            }
        }
        _ => {}
    }
    Ok(())
}
