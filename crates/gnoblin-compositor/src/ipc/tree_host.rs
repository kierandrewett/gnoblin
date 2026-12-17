//! The host of the `tree` namespace: the wire side of the tree. Requests from the plugin are
//! queued on the frame that owns the scene; the frame answers them, and its published batches
//! come back to the dispatcher as events.
//!
//! The dispatcher never touches the scene. It reads the session's holder under its lock, and
//! the frame reads and writes the same session between frames. A transaction pipelined straight
//! after `attach`, before the attach reply, is refused `not-privileged`: the plugin waits for
//! the attach reply before it transacts.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use gnoblin_input::GestureDelivery;
use gnoblin_proto::Envelope;
use gnoblin_proto::tree::seat::{ChordPayload, GesturePayload, PointerButtonPayload, PointerChordPayload};
use gnoblin_proto::tree::snapshot_node;
use gnoblin_proto::tree::tree::{
    AnswerPayload, AttachedPayload, ChangesPayload, EventPayload, ReplyPayload, SnapshotPayload, TrackEndedPayload,
    TransactArgs,
};
use gnoblin_render::transaction::{ClassInfo, Code, PluginTrackEnd, TreeChange, TreeOp, TreeRefusal, TreeTransaction};
use gnoblin_render::tree_classes::TreeClasses;
use gnoblin_render::tree_wire::{WireRefusal, changes_payload, set_record, transaction_from_wire, wire_index};
use gnoblin_types::{ClientId, NodeId};
use gnoblin_wayland::{
    ChordEvent, ChordState, FrameTreeEvent, ObservedInput, PointerButtonEvent, PointerChordEvent, RequestEdge,
    TreeAnswer, TreeBatch, TreeFrameInput, TreeHooks, TreeInput, TreeQueue, TreeRequest, keysym_name, keysym_text,
};

use super::server::IpcEvent;
use super::tree::{
    AttachMode, TreeAttached, TreeHolder, TreeReply, TreeSession, TreeSnapshot, observer_ops, snapshot_of,
    tree_listing, writes_controller, writes_head_camera,
};
use super::tree_effects::ShaderWrites;
use crate::log;

/// The namespace the tree answers on.
pub const NAMESPACE: &str = "tree";

/// The one version of the tree protocol this build serves. `attach` names it, over the socket and in process alike.
pub const VERSION: u64 = 1;

/// The members the tree answers on: `attach` and `transact` are requests, `answer` is the
/// plugin's reply to an `authenticate` change, and `snapshot`, `changes`, `event` and `chord`
/// are the events that follow them.
pub mod member {
    pub const ATTACH: &str = "attach";
    pub const TRANSACT: &str = "transact";
    pub const SNAPSHOT: &str = "snapshot";
    pub const CHANGES: &str = "changes";
    pub const EVENT: &str = "event";
    pub const CHORD: &str = "chord";
    pub const GESTURE: &str = "gesture";
    pub const POINTER_CHORD: &str = "pointer_chord";
    pub const POINTER_BUTTON: &str = "pointer_button";
    pub const ANSWER: &str = "answer";
    pub const TRACK_ENDED: &str = "track_ended";
}

/// What the frame tells one connection of the tree, whichever transport carries it. A socket connection hears it as the
/// frames of the `tree` namespace, which the dispatcher writes; an in-process plugin hears it through its mailbox
/// (`inproc_plugin`). It is the one thing the two differ in: the attach, the detach and the transaction are this file's,
/// for both.
#[derive(Debug)]
pub(crate) enum TreeDelivery {
    /// The frame applied a batch the connection must hear about.
    Changed(TreeBatch),
    /// The frame decided a queued attach: the snapshot to send with the answer, or the refusal.
    Attached {
        /// The request the answer belongs to.
        request_id: u64,
        /// The outcome.
        outcome: Result<(TreeAttached, TreeSnapshot), TreeRefusal>,
    },
    /// The frame answered a queued transaction.
    Reply {
        /// The request the answer belongs to.
        request_id: u64,
        /// The answer.
        reply: TreeReply,
    },
}

/// A connection that is served in this process instead of over a socket.
pub(crate) trait LocalSink: Send + Sync {
    /// Takes one delivery, on the frame's thread, so it never waits for the connection. `false` says the connection
    /// cannot be served any longer (it took nothing for too long): the host detaches it, as it drops a socket client
    /// that does not read.
    fn deliver(&self, delivery: TreeDelivery) -> bool;
}

/// Where deliveries go: the dispatcher, for a socket connection, or the sink a connection registered, for one served in
/// this process.
struct TreeRoute {
    events: Sender<IpcEvent>,
    local: Mutex<BTreeMap<ClientId, Arc<dyn LocalSink>>>,
}

/// The plugin's tree as the dispatcher sees it. Clones share one queue, one session and one
/// serial.
#[derive(Clone)]
pub struct TreeHostHandle {
    queue: TreeQueue,
    classes: Arc<TreeClasses>,
    route: Arc<TreeRoute>,
    session: Arc<Mutex<TreeSession>>,
    /// The serial of the last batch the frame published, read when a refusal answers.
    serial: Arc<AtomicU64>,
    /// What a write of a `shader` effect is checked against: the `compositor.user-shaders` setting, fixed for the session, and the
    /// sources the frame-cost watchdog has refused.
    shaders: ShaderWrites,
}

impl std::fmt::Debug for TreeHostHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TreeHostHandle").finish_non_exhaustive()
    }
}

impl TreeHostHandle {
    /// A host whose events go to `events`.
    ///
    /// # Errors
    ///
    /// Returns the reason the schema catalog or the class table could not be built.
    pub fn new(events: Sender<IpcEvent>) -> Result<Self, String> {
        let catalog = tree_listing(true).map_err(|error| error.to_string())?;
        let classes = Arc::new(TreeClasses::new(catalog)?);
        Ok(Self {
            queue: TreeQueue::default(),
            classes,
            route: Arc::new(TreeRoute {
                events,
                local: Mutex::new(BTreeMap::new()),
            }),
            session: Arc::new(Mutex::new(TreeSession::default())),
            serial: Arc::new(AtomicU64::new(0)),
            // The setting is on unless a document turns it off; the compositor sets it from the document before it serves.
            shaders: ShaderWrites::default().accepted(true),
        })
    }

    /// This host with the `shader` effect kind accepted or refused: the `compositor.user-shaders` setting, read once at
    /// startup. A host built without this call accepts it, as the setting's default does.
    #[must_use]
    pub fn with_user_shaders(mut self, accepted: bool) -> Self {
        self.shaders = self.shaders.accepted(accepted);
        self
    }

    /// This host with the list of sources the watchdog refused for the session: a write of one answers `bad-value`. The list is the
    /// composer's, shared, so a source refused while the session runs is refused here at once.
    #[must_use]
    pub fn with_shader_refusals(mut self, refusals: gnoblin_render_frame::shader::watchdog::ShaderRefusals) -> Self {
        self.shaders = self.shaders.refusing(refusals);
        self
    }

    /// Serves `client` in this process: what the frame tells it goes to `sink` and not to the dispatcher. The attach, the
    /// transaction and the detach are the same calls a socket connection makes.
    pub(crate) fn serve_locally(&self, client: ClientId, sink: Arc<dyn LocalSink>) {
        self.route
            .local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(client, sink);
    }

    /// Ends the local service of `client` and detaches it, so its hold, its nodes and its observation go as a closed
    /// socket's do.
    pub(crate) fn detach_locally(&self, client: ClientId) {
        self.route
            .local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&client);
        self.detach(client);
    }

    /// Hands `delivery` to the connection it is for.
    pub(crate) fn deliver(&self, client: ClientId, delivery: TreeDelivery) {
        let mut local = self.route.local.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sink) = local.get(&client) else {
            drop(local);
            let _ = self.route.events.send(IpcEvent::Tree { client, delivery });
            return;
        };
        // The route stays locked until a sink that refused is gone from it: a connection that comes back at once and is served
        // again (`serve_locally`, which waits for the lock) is not then unrouted by this refusal.
        if !sink.deliver(delivery) {
            local.remove(&client);
            drop(local);
            self.detach(client);
        }
    }

    /// The hooks the Wayland session's frame runs the tree with. The frame publishes each batch
    /// it applies; a batch goes to the plugin's connection when one holds the tree.
    #[must_use]
    pub fn hooks(&self) -> TreeHooks {
        let host = self.clone();
        let attached_session = Arc::clone(&self.session);
        TreeHooks {
            queue: self.queue.clone(),
            classes: Arc::clone(&self.classes) as Arc<dyn ClassInfo + Send + Sync>,
            attached: Arc::new(move || lock(&attached_session).has_attachments()),
            publish: Arc::new(move |batch: TreeBatch| {
                host.serial.store(batch.serial, Ordering::Release);
                let (holder, observers) = {
                    let session = lock(&host.session);
                    (session.holder(), session.observers())
                };
                // An observer hears the changes in serial order and nothing else: the answers, events and
                // chords of a batch are the plugin's.
                if !batch.changes.is_empty() {
                    for observer in observers {
                        host.deliver(
                            ClientId::new(observer.get()),
                            TreeDelivery::Changed(TreeBatch {
                                serial: batch.serial,
                                changes: batch.changes.clone(),
                                ..TreeBatch::default()
                            }),
                        );
                    }
                }
                if let Some(holder) = holder {
                    host.deliver(ClientId::new(holder.get()), TreeDelivery::Changed(batch));
                }
            }),
        }
    }

    /// Queues the attach of `client`. The frame decides it at the current serial and delivers the outcome and, on
    /// success, the snapshot to send. A holder takes the tree; an observer only reads it and never moves where the plugin
    /// places windows.
    pub fn attach(&self, client: ClientId, request_id: u64, is_owner: bool, mode: AttachMode) {
        let host = self.clone();
        self.queue.read(move |scene, serial| {
            let granted = match mode {
                AttachMode::Holder => lock(&host.session).attach(holder(client), is_owner),
                AttachMode::Observer => lock(&host.session).attach_observer(holder(client), is_owner),
            };
            let outcome = granted.map(|attachment| {
                if mode == AttachMode::Holder {
                    scene.set_holder_attached(true);
                }
                (
                    TreeAttached {
                        epoch: attachment.epoch,
                        root: scene.root(),
                        serial,
                    },
                    snapshot_of(scene, &host.classes, serial),
                )
            });
            host.deliver(client, TreeDelivery::Attached { request_id, outcome });
        });
    }

    /// Release what `client` has: the hold, when it is the holder, or its observation, when it is an observer. An
    /// observer's seats and controllers are destroyed with its connection, and so are the nodes a holder made
    /// (so the next holder builds on the compositor's tree), except the nodes observers made.
    pub fn detach(&self, client: ClientId) {
        let shared = Arc::clone(&self.session);
        let (released, made) = {
            let mut session = lock(&shared);
            let before = session.holder();
            session.detach(holder(client));
            (before != session.holder(), session.release_observer(holder(client)))
        };
        if released {
            let kept = Arc::clone(&shared);
            self.queue.reap_plugin_nodes(move || {
                let session = lock(&kept);
                session
                    .observers()
                    .into_iter()
                    .flat_map(|observer| session.made_by(observer))
                    .collect()
            });
            // The frame clears the flag at its next read, so the wm places windows again.
            self.queue
                .read(move |scene, _| scene.set_holder_attached(lock(&shared).holder().is_some()));
        }
        for node in made.into_iter().flatten() {
            // One transaction for each node, so one already gone does not keep the rest alive. It is admitted
            // whoever holds the tree, and nobody waits for its answer.
            let tx = TreeTransaction::new(vec![TreeOp::Destroy { node }]);
            self.queue
                .submit(self.serial.load(Ordering::Acquire), tx, || true, |_, _| {});
        }
    }

    /// Answers `args` as `client`, or queues it for the frame. `Some` is the answer now: a
    /// connection that does not hold the tree is refused `not-privileged`, and a transaction
    /// that does not convert is refused with its op. `None` means the frame answers later,
    /// with `IpcEvent::TreeReply`.
    pub fn transact(&self, client: ClientId, request_id: u64, mut args: TransactArgs) -> Option<TreeReply> {
        let me = holder(client);
        let (is_holder, owned) = {
            let session = lock(&self.session);
            (
                session.holder() == Some(me),
                session.is_observer(me).then(|| session.made_by(me)),
            )
        };
        if !is_holder && owned.is_none() {
            return Some(self.refusal(Code::NotPrivileged, -1));
        }
        let base_serial = args.base_serial;
        // Moved out, so the ops (and any call text they carry) leave `args` and are wiped by the
        // transaction that takes them, not kept alive by the request.
        let mut tx = match transaction_from_wire(std::mem::take(&mut args.ops), &self.shaders) {
            Ok(tx) => tx,
            Err(WireRefusal { refusal, reason }) => {
                // Why an effect entry was refused (a shader's line and column, the setting being off) goes to the log; the
                // reply carries the code only.
                if let Some(reason) = reason {
                    log::warn!(area = "tree", %reason, "an effect was refused");
                }
                return Some(self.refusal(refusal.code, refusal.failed_op));
            }
        };
        // An observer's seats and controllers, as the transaction would make and destroy them. They are recorded once
        // it applies.
        let mut made = None;
        if let Some(owned) = owned.filter(|_| !is_holder) {
            match observer_ops(&tx.ops, &owned) {
                Ok(touched) => made = Some(touched),
                Err(index) => {
                    return Some(self.refusal(Code::NotHolder, i32::try_from(index).unwrap_or(-1)));
                }
            }
            // The head pose and the hands are measurements that arrive every frame: each observer may write each only
            // so fast.
            if let Some(index) = writes_head_camera(&tx.ops, &owned)
                && !lock(&self.session).admit_pose(me, Instant::now())
            {
                return Some(self.refusal(Code::RateLimited, i32::try_from(index).unwrap_or(-1)));
            }
            if let Some(index) = writes_controller(&tx.ops, &owned)
                && !lock(&self.session).admit_controllers(me, Instant::now())
            {
                return Some(self.refusal(Code::RateLimited, i32::try_from(index).unwrap_or(-1)));
            }
            tx = tx.from_observer();
        }
        let host = self.clone();
        // Asked again when the frame applies: a holder that detached while the transaction
        // waited for the frame has lost the tree, and the frame refuses it. An observer that
        // detached has lost its place the same way.
        let admitted = {
            let host = self.clone();
            move || {
                let session = lock(&host.session);
                session.holder() == Some(me) || session.is_observer(me)
            }
        };
        self.queue.submit(base_serial, tx, admitted, move |serial, result| {
            if let (Some((made, destroyed)), Ok(_)) = (&made, &result) {
                lock(&host.session).record_made(me, made, destroyed);
            }
            host.deliver(
                client,
                TreeDelivery::Reply {
                    request_id,
                    reply: TreeReply { serial, result },
                },
            );
        });
        None
    }

    fn refusal(&self, code: Code, failed_op: i32) -> TreeReply {
        TreeReply {
            serial: self.serial.load(Ordering::Acquire),
            result: Err(TreeRefusal { failed_op, code }),
        }
    }
}

fn lock(session: &Mutex<TreeSession>) -> MutexGuard<'_, TreeSession> {
    session.lock().unwrap_or_else(PoisonError::into_inner)
}

fn holder(client: ClientId) -> TreeHolder {
    TreeHolder::new(client.get())
}

/// The attach answer as its wire payload.
#[must_use]
pub fn attached_payload(attached: TreeAttached) -> AttachedPayload {
    AttachedPayload {
        epoch: u64::from(attached.epoch),
        root: attached.root.map_or(0, NodeId::get),
        serial: attached.serial,
    }
}

/// The transact answer as its wire payload: the serial after it, and either the applied
/// flag with the nodes it removed, or the refused op and its code.
#[must_use]
pub fn reply_payload(reply: &TreeReply) -> ReplyPayload {
    match &reply.result {
        Ok(applied) => ReplyPayload {
            serial: reply.serial,
            applied: true,
            failed_op: -1,
            code: String::new(),
            removed: applied.changes.iter().flat_map(removed_nodes).collect(),
        },
        Err(refusal) => ReplyPayload {
            serial: reply.serial,
            applied: false,
            failed_op: i64::from(refusal.failed_op),
            code: refusal.code.as_str().to_owned(),
            removed: Vec::new(),
        },
    }
}

fn removed_nodes(change: &TreeChange) -> Vec<u64> {
    match change {
        TreeChange::Destroyed { removed, .. } => removed.iter().map(|node| node.get()).collect(),
        TreeChange::Created { .. } | TreeChange::Parented { .. } | TreeChange::Set { .. } => Vec::new(),
    }
}

/// One answer to a `call` the compositor settled, as the `answer` event.
#[must_use]
pub fn answer_payload(answer: &TreeAnswer) -> AnswerPayload {
    AnswerPayload {
        token: answer.token,
        result: answer.result.clone().into_bytes(),
        error: answer.error.clone(),
    }
}

/// The end of one timed `set` of the plugin, as the `track_ended` event: `completed` when it reached its target and
/// `cancelled` for every other end.
#[must_use]
pub fn track_ended_payload(end: &PluginTrackEnd) -> TrackEndedPayload {
    TrackEndedPayload {
        node: end.node.get(),
        property: end.key.clone(),
        reason: if end.completed { "completed" } else { "cancelled" }.to_owned(),
        tween: end.group.map_or(0, NodeId::get),
    }
}

/// The `edge` field of a request's event: the side or corner a resize names, empty for none.
fn edge_name(request: TreeRequest) -> String {
    request.edge().map_or("", RequestEdge::name).to_owned()
}

/// One tree event as its wire payload: the node it is for, its `kind`, and the fields that kind
/// carries. A `request` names the request (a `move` or `resize` a press holds the pointer for adds the
/// press's global `x`, `y` and its `button`, and a `resize` the `edge` its client named); a pointer kind carries node-local `x` and `y`, plus
/// `button` for press and release and `dx`, `dy` for scroll.
#[must_use]
pub fn event_payload(event: &FrameTreeEvent) -> EventPayload {
    let base = EventPayload {
        frame: event.frame,
        seq: event.seq,
        node: event.node.get(),
        ..Default::default()
    };
    match event.event {
        TreeFrameInput::Request(request) => EventPayload {
            kind: "request".to_owned(),
            request: request.name().to_owned(),
            edge: edge_name(request),
            ..base
        },
        // A move or resize a press holds the pointer for carries where the press went down (global logical) and its button.
        TreeFrameInput::Drag { request, x, y, button } => EventPayload {
            kind: "request".to_owned(),
            request: request.name().to_owned(),
            x,
            y,
            button: button.into(),
            edge: edge_name(request),
            ..base
        },
        TreeFrameInput::Menu { x, y } => EventPayload {
            kind: "request".to_owned(),
            request: "menu".to_owned(),
            x: f64::from(x),
            y: f64::from(y),
            ..base
        },
        // The workspace a `window.set_workspace` named, by the id the desktop knows it by, as the event's `text`.
        TreeFrameInput::Workspace { ref workspace } => EventPayload {
            kind: "request".to_owned(),
            request: "workspace".to_owned(),
            text: workspace.clone(),
            ..base
        },
        TreeFrameInput::Ready => EventPayload {
            kind: "ready".to_owned(),
            ..base
        },
        TreeFrameInput::Requested => EventPayload {
            kind: "requested".to_owned(),
            ..base
        },
        // A claimed chord is sent as the `chord` signal, see `chord_payload`.
        TreeFrameInput::Chord(_) => EventPayload {
            kind: "chord".to_owned(),
            ..base
        },
        // A claimed gesture is sent as the `gesture` signal, see `gesture_payload`.
        TreeFrameInput::Gesture(_) => EventPayload {
            kind: "gesture".to_owned(),
            ..base
        },
        // A claimed pointer chord is sent as the `pointer_chord` signal, see `pointer_chord_payload`.
        TreeFrameInput::PointerChord(_) => EventPayload {
            kind: "pointer_chord".to_owned(),
            ..base
        },
        // A button of a claimed pointer is sent as the `pointer_button` signal, see `pointer_button_payload`.
        TreeFrameInput::PointerButton(_) => EventPayload {
            kind: "pointer_button".to_owned(),
            ..base
        },
        // An observation's copy of the seat's input, in global logical coordinates. A key observed while the session is
        // not unlocked has no name and no text.
        TreeFrameInput::Observed(observed) => {
            let kind = observed.name().to_owned();
            match observed {
                ObservedInput::Key { pressed, keysym } => EventPayload {
                    kind,
                    key: keysym.map(keysym_name).unwrap_or_default(),
                    text: keysym.map(keysym_text).unwrap_or_default(),
                    pressed,
                    ..base
                },
                ObservedInput::Button { button, pressed, x, y } => EventPayload {
                    kind,
                    x,
                    y,
                    button: button.into(),
                    pressed,
                    ..base
                },
                ObservedInput::Motion { x, y } => EventPayload { kind, x, y, ..base },
                ObservedInput::Scroll { x, y, dx, dy } => EventPayload {
                    kind,
                    x,
                    y,
                    dx,
                    dy,
                    ..base
                },
                // The point's slot travels as the button, as a grabbed touch point's does.
                ObservedInput::Touch { slot, x, y, .. } => EventPayload {
                    kind,
                    x,
                    y,
                    button: slot.into(),
                    ..base
                },
            }
        }
        TreeFrameInput::Input(input) => {
            let kind = input.name().to_owned();
            match input {
                TreeInput::Press { x, y, button } | TreeInput::Release { x, y, button } => EventPayload {
                    kind,
                    x,
                    y,
                    button: button.into(),
                    ..base
                },
                TreeInput::Motion { x, y } | TreeInput::Enter { x, y } => EventPayload { kind, x, y, ..base },
                TreeInput::Scroll { x, y, dx, dy } => EventPayload {
                    kind,
                    x,
                    y,
                    dx,
                    dy,
                    ..base
                },
                TreeInput::Leave => EventPayload { kind, ..base },
                TreeInput::Key { pressed, keysym } => EventPayload {
                    kind,
                    key: keysym_name(keysym),
                    text: keysym_text(keysym),
                    pressed,
                    ..base
                },
                // A grabbed touch point's slot travels as the button.
                TreeInput::Touch { slot, x, y, .. } => EventPayload {
                    kind,
                    x,
                    y,
                    button: slot.into(),
                    ..base
                },
                TreeInput::Tablet {
                    x, y, button, pressed, ..
                } => EventPayload {
                    kind,
                    x,
                    y,
                    button: button.into(),
                    pressed,
                    ..base
                },
            }
        }
    }
}

/// The `chord` signal for a claimed chord that changed state.
#[must_use]
pub fn chord_payload(chord: &ChordEvent) -> ChordPayload {
    ChordPayload {
        id: chord.id,
        chord: chord.chord.clone(),
        state: match chord.state {
            ChordState::Press => "press",
            ChordState::Release => "release",
        }
        .to_owned(),
    }
}

/// The `pointer_chord` signal for a claimed pointer chord's drag that advanced.
#[must_use]
pub fn pointer_chord_payload(event: &PointerChordEvent) -> PointerChordPayload {
    PointerChordPayload {
        phase: event.phase.as_str().to_owned(),
        claim: event.claim,
        x: event.x,
        y: event.y,
        dx: event.dx,
        dy: event.dy,
        button: i64::from(event.button),
        modifiers: event.modifiers.clone(),
        time: i64::from(event.time),
    }
}

/// The `pointer_button` signal for a button of a claimed pointer that changed state.
#[must_use]
pub fn pointer_button_payload(event: &PointerButtonEvent) -> PointerButtonPayload {
    PointerButtonPayload {
        claim: event.claim,
        button: i64::from(event.button),
        state: if event.pressed { "press" } else { "release" }.to_owned(),
        x: event.x,
        y: event.y,
        time: i64::from(event.time),
    }
}

/// The `gesture` signal for a claimed touchpad gesture that advanced.
#[must_use]
pub fn gesture_payload(delivery: &GestureDelivery) -> GesturePayload {
    GesturePayload {
        id: delivery.id,
        kind: delivery.kind.as_str().to_owned(),
        fingers: i64::from(delivery.fingers),
        phase: delivery.phase.as_str().to_owned(),
        dx: delivery.dx,
        dy: delivery.dy,
        scale: delivery.scale,
        rotation: delivery.rotation,
    }
}

/// The snapshot as the `snapshot` events, one per chunk. The last carries `last`; a tree with
/// no nodes still sends one empty last chunk, so the client's read always ends.
#[must_use]
pub fn snapshot_payloads(snapshot: &TreeSnapshot) -> Vec<SnapshotPayload> {
    if snapshot.chunks.is_empty() {
        return vec![SnapshotPayload {
            serial: snapshot.serial,
            chunk: 0,
            last: true,
            nodes: Vec::new(),
        }];
    }
    let count = snapshot.chunks.len();
    snapshot
        .chunks
        .iter()
        .enumerate()
        .map(|(index, nodes)| SnapshotPayload {
            serial: snapshot.serial,
            chunk: u64::try_from(index).unwrap_or(u64::MAX),
            last: index + 1 == count,
            nodes: nodes
                .iter()
                .map(|node| snapshot_node::Properties {
                    id: node.id.get(),
                    parent: node.parent.map_or(0, NodeId::get),
                    index: wire_index(node.index),
                    class: node.class.clone().unwrap_or_default(),
                    title: node.title.clone(),
                    app_id: node.app_id.clone(),
                    props: node
                        .props
                        .iter()
                        .map(|(key, value)| set_record(node.id, key, value))
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

/// One message of the `tree` namespace that a delivery becomes. The socket writes each as a frame
/// ([`TreeMessage::into_envelope`]); an in-process plugin reads each as a `TreeIncoming` (`inproc_plugin`). The messages a
/// delivery is, and the order they come in, are decided here once, for both.
#[derive(Debug)]
pub(crate) enum TreeMessage {
    /// The attach answer.
    Attached { request_id: u64, payload: AttachedPayload },
    /// The attach refusal, with its code.
    AttachRefused { request_id: u64, code: String },
    /// One chunk of the snapshot.
    Snapshot(SnapshotPayload),
    /// The transact answer.
    Replied { request_id: u64, payload: ReplyPayload },
    /// The changes a frame applied.
    Changes(ChangesPayload),
    /// The answer to a call the compositor settled.
    Answer(AnswerPayload),
    /// The end of a timed `set`.
    TrackEnded(TrackEndedPayload),
    /// A claimed chord that changed state.
    Chord(ChordPayload),
    /// A claimed gesture that advanced.
    Gesture(GesturePayload),
    /// A claimed pointer chord's drag that advanced.
    PointerChord(PointerChordPayload),
    /// A button of a claimed pointer that changed state.
    PointerButton(PointerButtonPayload),
    /// An input or request event of a node.
    Event(EventPayload),
}

impl TreeMessage {
    /// The transact answer for `request_id`.
    pub(crate) fn replied(request_id: u64, reply: &TreeReply) -> Self {
        Self::Replied {
            request_id,
            payload: reply_payload(reply),
        }
    }

    /// The frame the socket writes for this message.
    pub(crate) fn into_envelope(self) -> Envelope {
        match self {
            Self::Attached { request_id, payload } => {
                Envelope::reply_message(NAMESPACE, member::ATTACH, request_id, &payload)
            }
            Self::AttachRefused { request_id, code } => Envelope::error(
                NAMESPACE,
                member::ATTACH,
                request_id,
                &code,
                "the tree refused the attach",
            ),
            Self::Snapshot(payload) => Envelope::event_message(NAMESPACE, member::SNAPSHOT, &payload),
            Self::Replied { request_id, payload } => {
                Envelope::reply_message(NAMESPACE, member::TRANSACT, request_id, &payload)
            }
            Self::Changes(payload) => Envelope::event_message(NAMESPACE, member::CHANGES, &payload),
            Self::Answer(payload) => Envelope::event_message(NAMESPACE, member::ANSWER, &payload),
            Self::TrackEnded(payload) => Envelope::event_message(NAMESPACE, member::TRACK_ENDED, &payload),
            Self::Chord(payload) => Envelope::event_message(NAMESPACE, member::CHORD, &payload),
            Self::Gesture(payload) => Envelope::event_message(NAMESPACE, member::GESTURE, &payload),
            Self::PointerChord(payload) => Envelope::event_message(NAMESPACE, member::POINTER_CHORD, &payload),
            Self::PointerButton(payload) => Envelope::event_message(NAMESPACE, member::POINTER_BUTTON, &payload),
            Self::Event(payload) => Envelope::event_message(NAMESPACE, member::EVENT, &payload),
        }
    }
}

impl TreeDelivery {
    /// What the connection is told, in the order it is told: a batch is its changes in the order they were applied, then
    /// each answer the frame settled, then each timed `set` that ended, then each event the frame delivered, one message
    /// apiece; an attach is its answer and then the whole snapshot, so the plugin has a whole tree before any change.
    pub(crate) fn into_messages(self) -> Vec<TreeMessage> {
        match self {
            Self::Changed(batch) => {
                let mut messages = Vec::new();
                if !batch.changes.is_empty() {
                    messages.push(TreeMessage::Changes(changes_payload(batch.serial, &batch.changes)));
                }
                messages.extend(
                    batch
                        .answers
                        .iter()
                        .map(|answer| TreeMessage::Answer(answer_payload(answer))),
                );
                messages.extend(
                    batch
                        .tracks
                        .iter()
                        .map(|end| TreeMessage::TrackEnded(track_ended_payload(end))),
                );
                messages.extend(batch.events.iter().map(|event| match &event.event {
                    TreeFrameInput::Chord(chord) => TreeMessage::Chord(chord_payload(chord)),
                    TreeFrameInput::Gesture(delivery) => TreeMessage::Gesture(gesture_payload(delivery)),
                    TreeFrameInput::PointerChord(event) => TreeMessage::PointerChord(pointer_chord_payload(event)),
                    TreeFrameInput::PointerButton(event) => TreeMessage::PointerButton(pointer_button_payload(event)),
                    _ => TreeMessage::Event(event_payload(event)),
                }));
                messages
            }
            Self::Attached {
                request_id,
                outcome: Ok((attached, snapshot)),
            } => {
                let mut messages = vec![TreeMessage::Attached {
                    request_id,
                    payload: attached_payload(attached),
                }];
                messages.extend(snapshot_payloads(&snapshot).into_iter().map(TreeMessage::Snapshot));
                messages
            }
            Self::Attached {
                request_id,
                outcome: Err(refusal),
            } => vec![TreeMessage::AttachRefused {
                request_id,
                code: refusal.code.as_str().to_owned(),
            }],
            Self::Reply { request_id, reply } => vec![TreeMessage::replied(request_id, &reply)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::tree::{TreeReply, snapshot_of};
    use gnoblin_render::{Actor, NodeSpec, Scene};
    use gnoblin_secret::SecretText;
    use gnoblin_types::Rect;
    use gnoblin_wayland::TreeFrame;
    use prost::Message;
    use std::time::Instant;

    /// A secret a plugin would send as a call's text argument.
    const PASSWORD: &str = "correct-horse-battery-staple";
    const ROOT: NodeId = NodeId::new(1);
    const SEAT: NodeId = NodeId::new(0x200);

    #[test]
    fn a_resize_request_carries_the_edge_its_client_named_and_other_requests_carry_none() {
        let event = |event: TreeFrameInput| FrameTreeEvent {
            frame: 1,
            seq: 2,
            node: NodeId::new(7),
            event,
        };
        let held = event_payload(&event(TreeFrameInput::Drag {
            request: TreeRequest::Resize(Some(RequestEdge::BottomLeft)),
            x: 10.0,
            y: 20.0,
            button: 0x110,
        }));
        assert_eq!(
            (held.request.as_str(), held.edge.as_str(), held.x, held.y, held.button),
            ("resize", "bottom_left", 10.0, 20.0, 0x110)
        );
        let plain = event_payload(&event(TreeFrameInput::Request(TreeRequest::Resize(Some(
            RequestEdge::Top,
        )))));
        assert_eq!((plain.request.as_str(), plain.edge.as_str()), ("resize", "top"));
        for request in [TreeRequest::Resize(None), TreeRequest::Move, TreeRequest::Maximize] {
            let payload = event_payload(&event(TreeFrameInput::Request(request)));
            assert_eq!(payload.edge, "", "{request:?}");
        }
    }

    /// Fails if `needle` is in `bytes` or in the Debug text of the payload.
    fn assert_no_password(label: &str, wire: &[u8], debug: &str) {
        let needle = PASSWORD.as_bytes();
        assert!(
            !wire.windows(needle.len()).any(|window| window == needle),
            "{label}: the password is in the encoded bytes"
        );
        assert!(!debug.contains(PASSWORD), "{label}: the password is in the Debug text");
    }

    /// A seat claim carrying the password, applied through a real frame with the real schema.
    /// Every payload the compositor sends for it (reply, changes, snapshot) is encoded and
    /// scanned: the password must be in none of them, though the frame does keep it for the
    /// claim it runs.
    #[test]
    fn a_call_password_is_in_no_encoded_payload() {
        let (events, _events_rx) = std::sync::mpsc::channel();
        let host = TreeHostHandle::new(events).expect("host builds");
        let mut frame = TreeFrame::with_hooks(host.hooks());
        let mut scene = Scene::new();
        scene
            .insert_as(Actor::Compositor, ROOT, NodeSpec::new(Rect::new(0, 0, 100, 100)))
            .expect("root inserts");
        scene.set_root(Some(ROOT)).expect("root names");

        type Replies = Vec<(u64, Result<gnoblin_render::transaction::TreeApplied, TreeRefusal>)>;
        let replies: Arc<Mutex<Replies>> = Arc::default();
        let sink = Arc::clone(&replies);
        frame.queue().submit(
            0,
            TreeTransaction::new(vec![
                TreeOp::New {
                    class: "seat".to_owned(),
                    id: SEAT,
                },
                TreeOp::Insert {
                    node: SEAT,
                    parent: ROOT,
                    index: None,
                },
                TreeOp::TreeCall {
                    node: SEAT,
                    method: "claim".to_owned(),
                    args: vec![7],
                    text: SecretText::new(PASSWORD),
                    token: 1,
                },
            ]),
            || true,
            move |serial, result| sink.lock().unwrap().push((serial, result)),
        );
        frame.drain(&mut scene, Instant::now);

        let (serial, result) = replies.lock().unwrap().remove(0);
        let applied = result.expect("the transaction applies");
        assert_eq!(frame.take_claims().len(), 1, "the frame keeps the claim it runs");

        let changes = changes_payload(serial, &applied.changes);
        let reply = reply_payload(&TreeReply {
            serial,
            result: Ok(applied),
        });
        let snapshot = snapshot_payloads(&snapshot_of(&scene, &host.classes, serial));

        let changes_wire = changes.encode_to_vec();
        assert_no_password("changes", &changes_wire, &format!("{changes:?}"));
        let reply_wire = reply.encode_to_vec();
        assert_no_password("reply", &reply_wire, &format!("{reply:?}"));
        for payload in &snapshot {
            assert_no_password("snapshot", &payload.encode_to_vec(), &format!("{payload:?}"));
        }
    }
}
