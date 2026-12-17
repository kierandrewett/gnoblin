//! An in-memory compositor behind the [`TreeLink`] seam: the fake every plugin runtime's tests share.
//!
//! [`FakeCompositor`] answers a plugin's transaction the way the real compositor does, with the real compositor's own
//! pieces: the ops are read with the tree's wire codec (`gnoblin_render::tree_wire`), checked with the revision rule
//! (`gnoblin_render::tree_revision`) and applied by the validator (`gnoblin_render::transaction::validate_and_apply`) to a
//! scene, against the schema catalog's `tree` classes (`gnoblin_render::tree_classes`). A write the real compositor
//! refuses (`read-only`, `wrong-type`, `unknown-member`, a stale base, ...) is refused here with the same code and op, and
//! the change batch of an applied one is written with the same codec. The compositor's own writes (a window's title, a
//! seat's pointer) go through the compositor's write rule (`gnoblin_render::transaction::compositor_set`), so a test
//! cannot give the plugin a value the compositor would never hold. A `shader` effect is taken as the compositor takes it:
//! while user shaders are on (the compositor's default, until a seat's `user_shaders` says `false`), with its source
//! compiled by the renderers' validator (`gnoblin_render_frame::shader::user`). The frame-cost watchdog, which refuses a
//! source after frames over budget, has nothing to watch: the fake draws no frames.
//!
//! Beside the rules it can be made to misbehave in the ways a link to the real one does ([`Fault`]: a stale base raced by
//! a batch, a late or dead link), and to give the refusals a plugin must handle that no write of a working plugin draws. It
//! also keeps what the plugin did to it (the ops it sent, the seat claims it holds) so a test asserts on the compositor's
//! side. It is shared by the suites of the native plugin core (`gnoblin-core-impl`) and the native std (`gnoblin-std-impl`), so
//! there is one fake.
//!
//! The fake is single-threaded (`Rc`): a test drives it from the thread that runs the plugin.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::LazyLock;

use gnoblin_proto::tree_value::WireValue;
use gnoblin_render::transaction::{TreeCall, TreeChange, TreeRefusal, TreeValue, compositor_set, validate_and_apply};
use gnoblin_render::tree_classes::TreeClasses;
use gnoblin_render::tree_effects::ShaderCheck;
use gnoblin_render::tree_revision::{TreeRevisions, schema_readonly};
use gnoblin_render::tree_wire::{changes_payload, transaction_from_wire, tree_value};
use gnoblin_render::{Actor, NodeSpec, Rect, Scene};
use gnoblin_render_frame::shader;
use gnoblin_schema::Catalog;
use gnoblin_tree_client::tree_link::{incoming_changes, to_op};
use gnoblin_tree_client::tree_mirror::{
    Attached, EventFields, LinkError, MirrorChange, MirrorChangeKind, MirrorValue, SnapshotNode, TreeEvent,
    TreeIncoming, TreeLink, TreeTx, TxOp, TxReply,
};
use gnoblin_types::NodeId;

/// The `tree` classes of the schema catalog: the files the compositor embeds (its `build.rs` reads the same directory).
static CLASSES: LazyLock<TreeClasses> = LazyLock::new(|| {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../gnoblin-schema/schema"));
    TreeClasses::new(Catalog::load_dir(dir).expect("the schema directory loads")).expect("the tree namespace")
});

pub const ROOT: u64 = 1;
pub const LEFT: u64 = 272;

// ---- the fake compositor ------------------------------------------------------------------------------------------

pub struct Node {
    pub class: String,
    pub parent: u64,
    pub children: Vec<u64>,
    pub props: BTreeMap<String, MirrorValue>,
}

/// A call the plugin sent, with the secret text it carried.
#[derive(Clone, Debug, PartialEq)]
pub struct SentCall {
    pub node: u64,
    pub method: String,
    pub args: Vec<u8>,
    pub token: u64,
    pub text: String,
}

/// A claim the plugin holds on a seat: a chord, a gesture, a device, the buttons of a pointer or an input grab, by the id it
/// allocated.
#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub id: i64,
    /// `claim`, `claim_gesture`, `claim_device`, `claim_pointer` or `grab`.
    pub method: String,
    /// The call's text: the chord, the gesture's kind, the device name or a grab's scope, behind `device` and a line feed
    /// when scoped.
    pub text: String,
    /// The claim's second integer: a chord's grab flag, a gesture's finger count or a grab's node; 0 for a device.
    pub second: i64,
    /// The seat node the call was made on.
    pub seat: u64,
}

/// A pointer chord's drag as the fake streams it: where it began and what the chord is.
#[derive(Clone, Debug, PartialEq)]
pub struct Drag {
    pub seat: u64,
    pub origin: (f64, f64),
    pub button: i64,
    pub modifiers: String,
}

/// How the fake answers a transaction other than by the compositor's rules, or how the link behaves around it. Faults are
/// queued with [`FakeCompositor::fault`] and each one takes the next transaction the plugin sends, in order; once the
/// queue is empty every transaction meets the rules again.
#[derive(Clone, Debug)]
pub enum Fault {
    /// `stale-base`: a batch the plugin had not read changed a node the transaction names. `racing` is that batch: the
    /// compositor publishes it (the serial moves, the node's change is announced) and then refuses, applying nothing.
    /// `failed_op` is the index of the first op on a node `racing` changed when it is `None`, as the real check names
    /// it; `Some(-1)` is the refusal of a base older than the history the compositor keeps, which names no op.
    StaleBase {
        failed_op: Option<i64>,
        racing: Vec<MirrorChange>,
    },
    /// `unknown-node` at `failed_op`, after the compositor destroyed `destroyed` and published it, for a test of how the
    /// plugin takes that code on a call. The compositor's rules answer that race `stale-base` (see [`Fault::StaleBase`]);
    /// `unknown-node` reaches a plugin only for a node it never read, which no working plugin names.
    UnknownNode { failed_op: i64, destroyed: u64 },
    /// A refusal for a reason that is the script's and not the base's, spelled as the compositor's table spells it
    /// (`read-only`, `not-finite`, `too-large`, `bad-value`, ...), for a test of how the plugin takes a code that no write
    /// of a working plugin draws from the rules. `failed_op` is the first op that failed, or `-1` for the whole batch. It
    /// applies nothing and publishes nothing, so no newer base cures it: the same op sent again is refused again.
    Refuse { code: &'static str, failed_op: i64 },
    /// The compositor applies the transaction and answers it, but nothing it says from now on (this answer and
    /// everything behind it, in order) reaches the plugin until the plugin has polled `polls` times: a compositor that
    /// is slow to answer.
    Late { polls: usize },
    /// The link dies as the transaction is sent: nothing is applied and `transact` fails, as a write to a socket the
    /// compositor has closed does. Every later call on the link fails too, until [`FakeCompositor::reconnect`].
    Disconnect,
}

/// The compositor's check of a `shader` effect: the `compositor.user-shaders` setting, as the seats publish it, and the
/// renderers' validator for the source. No source is refused for the session: that is the frame-cost watchdog's, and the
/// fake draws no frames.
#[derive(Clone, Copy, Debug)]
struct ShaderGate {
    accepted: bool,
}

impl ShaderCheck for ShaderGate {
    fn accepts_shaders(&self) -> bool {
        self.accepted
    }

    fn refused(&self, _source: &str) -> Option<String> {
        None
    }

    fn refused_key(&self, _key: gnoblin_render::ShaderKey) -> Option<String> {
        None
    }

    fn validate(&self, source: &str) -> Result<bool, String> {
        shader::user::validate(source)
            .map(|checked| checked.backdrop())
            .map_err(|error| error.to_string())
    }

    fn validate_pass(&self, source: &str) -> Result<bool, String> {
        shader::program::validate(source)
            .map(|checked| checked.second())
            .map_err(|error| error.to_string())
    }
}

pub struct Compositor {
    /// The tree as the plugin is told of it: every node, its parent, children and values. A test reads it; it writes a value
    /// through [`FakeCompositor::preset`] or [`FakeCompositor::external_set`], which keep [`Compositor::scene`] with it.
    pub nodes: BTreeMap<u64, Node>,
    /// The same tree as the compositor's scene, which the validator checks a transaction against.
    pub scene: Scene,
    /// The nodes each published batch changed, for the revision rule.
    pub revisions: TreeRevisions,
    /// The claims made and not given up, in the order they were made.
    pub claims: Vec<Claim>,
    pub serial: u64,
    /// The ops of each transaction the plugin sent, in order.
    pub sent: Vec<Vec<TxOp>>,
    pub queue: Vec<TreeIncoming>,
    /// The faults the next transactions meet, oldest first.
    pub faults: VecDeque<Fault>,
    /// How many transactions were refused.
    pub refused: usize,
    /// While above zero, a poll returns nothing and counts it down: what [`Fault::Late`] sets.
    pub stall: usize,
    /// Whether the link is dead: every call on it fails. See [`Fault::Disconnect`].
    pub dead: bool,
    /// How many of the batches the compositor publishes next are lost on the way.
    pub drop_batches: usize,
    /// Refuse every `n`th transaction `stale-base`, naming no op, and apply the others; `0` refuses none. A refusal of
    /// that kind changes nothing the plugin can read, so a suite that passes without it passes with it too. Set from
    /// `GNOBLIN_FAKE_REFUSE_EVERY`, so a whole suite can be run with refusals turned on.
    pub refuse_every: usize,
    /// How many transactions have landed (refused ones included), for `refuse_every`.
    pub landed: usize,
    /// The claim calls the plugin made, in order, unclaims included: `(method, id, second, text)`.
    pub claim_calls: Vec<(String, i64, i64, String)>,
    /// The claims the compositor refused, as `(method, text)`: while [`Compositor::refuse_duplicate_claims`] is set, a
    /// claim of a chord, a gesture or a device that another live claim on the same seat holds.
    pub refused_claims: Vec<(String, String)>,
    /// Whether a claim another live claim on the same seat already holds is refused, as the real compositor refuses it.
    pub refuse_duplicate_claims: bool,
    /// The pointer chord drags in flight, by claim id.
    pub drags: BTreeMap<i64, Drag>,
    /// How many of the transactions the plugin sent [`FakeCompositor::take_ops`] has handed over already.
    pub reported: usize,
    /// While set, a transaction is recorded and held until [`FakeCompositor::release`], as a real compositor echoes
    /// them later.
    pub hold: bool,
    /// The transactions held back.
    pub held: Vec<TreeTx>,
    /// Whether a `shader` effect is accepted: the `compositor.user-shaders` setting, which is on unless a seat's
    /// `user_shaders` (the compositor publishes the setting there) says `false`.
    pub user_shaders: bool,
}

#[derive(Clone)]
pub struct FakeCompositor(Rc<RefCell<Compositor>>);

pub fn change(kind: MirrorChangeKind, node: u64) -> MirrorChange {
    MirrorChange {
        kind,
        node,
        class: String::new(),
        parent: 0,
        index: 0,
        key: String::new(),
        value: None,
        removed: Vec::new(),
    }
}

pub fn set_change(node: u64, key: &str, value: MirrorValue) -> MirrorChange {
    MirrorChange {
        key: key.to_owned(),
        value: Some(value),
        ..change(MirrorChangeKind::Set, node)
    }
}

pub fn text(value: &str) -> MirrorValue {
    MirrorValue::Text(value.to_owned())
}

/// The `pointer_chord` signal of `drag` in `phase` with the pointer at `at`.
fn drag_message(
    claim: i64,
    drag: &Drag,
    phase: &str,
    at: (f64, f64),
) -> gnoblin_tree_client::tree_mirror::TreePointerChord {
    gnoblin_tree_client::tree_mirror::TreePointerChord {
        claim,
        phase: phase.to_owned(),
        x: at.0,
        y: at.1,
        dx: at.0 - drag.origin.0,
        dy: at.1 - drag.origin.1,
        button: drag.button,
        modifiers: drag.modifiers.clone(),
        time: 0,
    }
}

/// Where the seat's pointer is, as the fake holds it.
fn pointer_at(c: &Compositor, seat: u64) -> (f64, f64) {
    let props = &c.nodes[&seat].props;
    let axis = |key: &str| match props.get(key) {
        Some(MirrorValue::Double(value)) => *value,
        _ => 0.0,
    };
    (axis("pointer_x"), axis("pointer_y"))
}

impl Default for Compositor {
    fn default() -> Self {
        Self::new()
    }
}

impl Compositor {
    pub fn new() -> Self {
        let root = Node {
            class: "node".to_owned(),
            parent: 0,
            children: Vec::new(),
            props: BTreeMap::new(),
        };
        let mut scene = Scene::new();
        let id = NodeId::new(ROOT);
        scene
            .insert(id, NodeSpec::new(Rect::new(0, 0, 0, 0)))
            .and_then(|()| scene.set_class(id, Some("node".to_owned())))
            .and_then(|()| scene.set_root(Some(id)))
            .expect("an empty scene takes the root");
        Self {
            nodes: BTreeMap::from([(ROOT, root)]),
            scene,
            revisions: TreeRevisions::new(),
            serial: 1,
            claims: Vec::new(),
            sent: Vec::new(),
            queue: Vec::new(),
            faults: VecDeque::new(),
            refused: 0,
            stall: 0,
            dead: false,
            drop_batches: 0,
            refuse_every: std::env::var("GNOBLIN_FAKE_REFUSE_EVERY")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            landed: 0,
            claim_calls: Vec::new(),
            refused_claims: Vec::new(),
            refuse_duplicate_claims: false,
            drags: BTreeMap::new(),
            reported: 0,
            hold: false,
            held: Vec::new(),
            user_shaders: true,
        }
    }

    /// `node` and everything beneath it.
    pub fn subtree(&self, node: u64) -> Vec<u64> {
        let mut out = vec![node];
        let mut at = 0;
        while at < out.len() {
            if let Some(entry) = self.nodes.get(&out[at]) {
                out.extend(entry.children.iter().copied());
            }
            at += 1;
        }
        out
    }

    pub fn detach(&mut self, node: u64) {
        let parent = self.nodes.get(&node).map_or(0, |entry| entry.parent);
        if let Some(entry) = self.nodes.get_mut(&parent) {
            entry.children.retain(|child| *child != node);
        }
    }

    /// The compositor's check of a `shader` effect, as the session's setting stands.
    fn shaders(&self) -> ShaderGate {
        ShaderGate {
            accepted: self.user_shaders,
        }
    }

    /// Answers `tx` by the compositor's rules: its ops read with the wire codec, its base checked by the revision rule
    /// and the ops applied to the scene by the validator. An applied transaction's changes are published at its serial,
    /// written with the same codec; a refused one is answered with the refusal's code and op and changes nothing.
    fn answer(&mut self, tx: &TreeTx) {
        let ops = tx.ops.iter().map(to_op).collect();
        let applied = transaction_from_wire(ops, &self.shaders())
            .map_err(|refused| refused.refusal)
            .and_then(|transaction| {
                self.revisions
                    .check(
                        tx.base_serial,
                        self.serial,
                        &[],
                        &transaction,
                        &schema_readonly(&self.scene, &*CLASSES),
                    )
                    .map(|()| transaction)
            })
            .and_then(|transaction| validate_and_apply(&mut self.scene, &*CLASSES, Actor::Plugin, transaction));
        let applied = match applied {
            Ok(applied) => applied,
            Err(refusal) => return self.refuse(refusal),
        };
        for call in &applied.calls {
            self.call(call);
        }
        // The plugin stamps a transaction with the serial after its base; a batch of the compositor's own may have taken
        // that serial, and then the change goes out at the next one.
        let serial = tx.serial.max(self.serial + u64::from(!applied.changes.is_empty()));
        self.stamp(serial, &applied.changes);
        // The compositor sends no change message for a transaction that changed no node.
        if !applied.changes.is_empty() {
            let changes = mirror_changes(serial, &applied.changes);
            for change in &changes {
                self.apply_change(change);
            }
            self.deliver(serial, changes);
        }
        let removed = applied
            .changes
            .iter()
            .flat_map(|change| match change {
                TreeChange::Destroyed { removed, .. } => removed.iter().map(|node| node.get()).collect(),
                _ => Vec::new(),
            })
            .collect();
        self.queue.push(TreeIncoming::Reply(TxReply {
            serial: self.serial,
            applied: true,
            failed_op: -1,
            code: String::new(),
            removed,
        }));
    }

    /// Answers a transaction refused with `refusal`, at the serial the compositor holds: nothing changed.
    fn refuse(&mut self, refusal: TreeRefusal) {
        self.refused += 1;
        self.queue.push(TreeIncoming::Reply(TxReply {
            serial: self.serial,
            applied: false,
            failed_op: i64::from(refusal.failed_op),
            code: refusal.code.as_str().to_owned(),
            removed: Vec::new(),
        }));
    }

    /// Moves the serial to `serial` and records what the batch published there changed, for the revision rule. A serial
    /// passed over is a batch that changed nothing. A serial at or below the one held moves nothing.
    fn stamp(&mut self, serial: u64, changes: &[TreeChange]) {
        if serial <= self.serial {
            return;
        }
        for skipped in self.serial + 1..serial {
            self.revisions
                .record(skipped, &[], &schema_readonly(&self.scene, &*CLASSES));
        }
        self.revisions
            .record(serial, changes, &schema_readonly(&self.scene, &*CLASSES));
        self.serial = serial;
    }

    /// Publishes `changes` as the compositor's own batch at the next serial: recorded for the revision rule, then sent.
    fn publish(&mut self, changes: Vec<MirrorChange>) {
        let serial = self.serial + 1;
        let shaders = self.shaders();
        let recorded: Vec<TreeChange> = changes.iter().map(|change| tree_change(change, &shaders)).collect();
        self.stamp(serial, &recorded);
        self.deliver(serial, changes);
    }

    /// Queues a batch of changes for the plugin, unless a drop is pending: then the batch is lost, and the one after it
    /// skips its serial.
    fn deliver(&mut self, serial: u64, changes: Vec<MirrorChange>) {
        if self.drop_batches > 0 {
            self.drop_batches -= 1;
            return;
        }
        self.queue.push(TreeIncoming::Changes { serial, changes });
    }

    /// Keeps a change the scene took in the tree the plugin is told of.
    fn apply_change(&mut self, change: &MirrorChange) {
        match change.kind {
            MirrorChangeKind::Created => {
                self.nodes.insert(
                    change.node,
                    Node {
                        class: change.class.clone(),
                        parent: 0,
                        children: Vec::new(),
                        props: BTreeMap::new(),
                    },
                );
            }
            MirrorChangeKind::Parented => {
                self.detach(change.node);
                if let Some(parent) = self.nodes.get_mut(&change.parent) {
                    let at =
                        usize::try_from(change.index).map_or(parent.children.len(), |at| at.min(parent.children.len()));
                    parent.children.insert(at, change.node);
                }
                if let Some(node) = self.nodes.get_mut(&change.node) {
                    node.parent = change.parent;
                }
            }
            MirrorChangeKind::Set => {
                if let (Some(node), Some(value)) = (self.nodes.get_mut(&change.node), &change.value) {
                    node.props.insert(change.key.clone(), value.clone());
                }
            }
            MirrorChangeKind::Destroyed => self.remove(change.node),
        }
    }

    /// Removes `node` and its subtree from the tree the plugin is told of.
    fn remove(&mut self, node: u64) {
        let removed = self.subtree(node);
        self.detach(node);
        for id in &removed {
            self.nodes.remove(id);
        }
    }

    /// A node the compositor holds already, as at boot or as it maps one: in both trees, under `parent` (`0` for none),
    /// with `props` written as the compositor writes them. A window is placed under its parent as a plugin places one, so
    /// the plugin may move it; any other node is parented by the compositor, which the plugin may not undo.
    ///
    /// # Panics
    ///
    /// The scene refuses the node or one of its values: a fixture the real compositor could not hold.
    fn place(&mut self, id: u64, parent: u64, class: &str, props: Vec<(String, MirrorValue)>) {
        let node = NodeId::new(id);
        let placed_by_plugin = class == "window";
        let mut spec = NodeSpec::new(Rect::new(0, 0, 0, 0));
        if parent != 0 && !placed_by_plugin {
            spec.parent = Some(NodeId::new(parent));
        }
        self.scene
            .insert(node, spec)
            .and_then(|()| self.scene.set_class(node, Some(class.to_owned())))
            .and_then(|()| {
                if parent != 0 && placed_by_plugin {
                    self.scene.reparent_as(Actor::Plugin, node, Some(NodeId::new(parent)))
                } else {
                    Ok(())
                }
            })
            .unwrap_or_else(|error| panic!("the scene refuses node {id} ({class}) under {parent}: {error}"));
        self.nodes.insert(
            id,
            Node {
                class: class.to_owned(),
                parent,
                children: Vec::new(),
                props: BTreeMap::new(),
            },
        );
        if let Some(entry) = self.nodes.get_mut(&parent) {
            entry.children.push(id);
        }
        for (key, value) in props {
            self.write(id, &key, value);
        }
    }

    /// The compositor's own write of `key` of `node`, in both trees, by the compositor's write rule. Nothing is published.
    ///
    /// # Panics
    ///
    /// The rule refuses the value (a kind or a reference the schema does not allow): a value the real compositor never
    /// holds, so a test that gives it to the plugin tests nothing real.
    fn write(&mut self, node: u64, key: &str, value: MirrorValue) {
        let shaders = self.shaders();
        let Some(entry) = self.nodes.get_mut(&node) else {
            return;
        };
        let class = entry.class.clone();
        let id = NodeId::new(node);
        let held = tree_value(WireValue::from(value.clone()), &shaders).unwrap_or_else(|(code, reason)| {
            panic!("the compositor cannot hold {value:?} as `{key}` of node {node} ({class}): {code:?} {reason:?}")
        });
        // A seat's name is also what the scene knows the seat by (its pointer input and its claims name it).
        if let (true, "name", TreeValue::Text(name)) = (class == "seat", key, &held) {
            self.scene.set_seat_name(id, name.clone());
        }
        // A seat publishes the session's `compositor.user-shaders`: what it says is what the compositor takes.
        if let (true, "user_shaders", TreeValue::Bool(on)) = (class == "seat", key, &held) {
            self.user_shaders = *on;
        }
        if let Err(code) = compositor_set(&mut self.scene, &*CLASSES, id, key, held) {
            panic!(
                "the compositor's write of {value:?} as `{key}` of node {node} ({class}) is refused {}",
                code.as_str()
            );
        }
        entry.props.insert(key.to_owned(), value);
    }

    /// The compositor destroys `node` and its subtree, in both trees. Nothing is published.
    fn destroy(&mut self, node: u64) -> Vec<u64> {
        if self.scene.contains(NodeId::new(node)) {
            self.scene
                .remove(NodeId::new(node))
                .unwrap_or_else(|error| panic!("the scene refuses to remove node {node}: {error}"));
        }
        let removed = self.subtree(node);
        self.remove(node);
        removed
    }

    /// What the compositor does with a call it took: a seat claim is held (or refused, as a duplicate), and an unclaim lets
    /// one go.
    fn call(&mut self, call: &TreeCall) {
        let node = call.node.get();
        let method = call.method.as_str();
        let id = call.args.first().copied();
        if matches!(
            method,
            "claim"
                | "claim_gesture"
                | "claim_touch_gesture"
                | "claim_device"
                | "claim_pointer"
                | "claim_region"
                | "grab"
        ) && let Some(id) = id
        {
            let text = call.text.expose().to_owned();
            let second = call.args.get(1).copied().unwrap_or(0);
            self.claim_calls.push((method.to_owned(), id, second, text.clone()));
            // A gesture is held by its kind and its finger count: three and four fingers are two claims.
            let held = self.refuse_duplicate_claims
                && self.claims.iter().any(|other| {
                    other.id != id
                        && other.method == method
                        && other.text == text
                        && other.seat == node
                        && (!matches!(method, "claim_gesture" | "claim_touch_gesture") || other.second == second)
                });
            if held {
                self.refused_claims.push((method.to_owned(), text));
            } else {
                self.claims.push(Claim {
                    id,
                    method: method.to_owned(),
                    text,
                    second,
                    seat: node,
                });
            }
        }
        if method == "unclaim"
            && let Some(id) = id
        {
            self.claims.retain(|claim| claim.id != id);
            // A drag whose claim goes ends without a word to the owner.
            self.drags.remove(&id);
            self.claim_calls.push((method.to_owned(), id, 0, String::new()));
        }
    }
}

/// The changes the scene took, as the plugin reads them: written with the compositor's codec and read back with the link's.
fn mirror_changes(serial: u64, changes: &[TreeChange]) -> Vec<MirrorChange> {
    match incoming_changes(changes_payload(serial, changes)) {
        Ok(TreeIncoming::Changes { changes, .. }) => changes,
        other => panic!("the codec's own change batch does not read back: {other:?}"),
    }
}

/// A change the compositor publishes of its own, as the revision rule records it.
///
/// # Panics
///
/// A `set` of a value the compositor cannot hold.
fn tree_change(change: &MirrorChange, shaders: &ShaderGate) -> TreeChange {
    let node = NodeId::new(change.node);
    let index = usize::try_from(change.index).unwrap_or(0);
    match change.kind {
        MirrorChangeKind::Created => TreeChange::Created {
            node,
            class: change.class.clone(),
            index,
        },
        MirrorChangeKind::Parented => TreeChange::Parented {
            node,
            parent: NodeId::new(change.parent),
            index,
        },
        MirrorChangeKind::Set => {
            let value = change.value.clone().map_or(Ok(TreeValue::Node(None)), |value| {
                tree_value(WireValue::from(value), shaders)
            });
            TreeChange::Set {
                node,
                key: change.key.clone(),
                value: value.unwrap_or_else(|(code, reason)| {
                    panic!(
                        "the compositor publishes a value of `{}` it cannot hold: {code:?} {reason:?}",
                        change.key
                    )
                }),
            }
        }
        MirrorChangeKind::Destroyed => TreeChange::Destroyed {
            node,
            removed: change.removed.iter().map(|removed| NodeId::new(*removed)).collect(),
        },
    }
}

impl Default for FakeCompositor {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeCompositor {
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new(Compositor::new())))
    }

    /// Queues `fault` for the next transaction that has none yet. See [`Fault`].
    pub fn fault(&self, fault: Fault) {
        self.0.borrow_mut().faults.push_back(fault);
    }

    /// Queues `count` stale-base refusals at `failed_op`, each after a racing batch that writes `node`'s `key`, as the
    /// compositor's own writes to a window do.
    pub fn stale(&self, count: usize, failed_op: Option<i64>, node: u64, key: &str) {
        for round in 0..count {
            self.fault(Fault::StaleBase {
                failed_op,
                racing: vec![set_change(node, key, text(&format!("race{round}")))],
            });
        }
    }

    /// How many transactions the fake refused.
    pub fn refused(&self) -> usize {
        self.0.borrow().refused
    }

    /// The link dies now: every later call on it fails, as one to a compositor that exited does.
    pub fn disconnect(&self) {
        self.0.borrow_mut().dead = true;
    }

    /// A new connection after the old one died. What the compositor held for the dead one is gone, as it is when a
    /// connection ends: the claims it made, and what it had not said yet.
    pub fn reconnect(&self) {
        let mut c = self.0.borrow_mut();
        c.dead = false;
        c.stall = 0;
        c.claims.clear();
        c.queue.clear();
    }

    /// The next `count` batches of changes the compositor publishes are lost on the way to the plugin, so the batch
    /// after them skips serials.
    pub fn drop_batches(&self, count: usize) {
        self.0.borrow_mut().drop_batches = count;
    }

    /// Refuses every `n`th transaction from now on, as [`Compositor::refuse_every`] says; `0` stops.
    pub fn refuse_every(&self, n: usize) {
        let mut c = self.0.borrow_mut();
        c.refuse_every = n;
        c.landed = 0;
    }

    /// From now on a claim that another live claim on the same seat already holds is refused, as the real compositor
    /// refuses it. What was refused is in [`Compositor::refused_claims`].
    pub fn refuse_duplicate_claims(&self) {
        self.0.borrow_mut().refuse_duplicate_claims = true;
    }

    /// From now on a transaction is recorded and held until [`Self::release`], as a real compositor echoes them later.
    pub fn hold(&self) {
        self.0.borrow_mut().hold = true;
    }

    /// Answers every held transaction, in order, as the compositor echoes them. The fake goes on holding.
    pub fn release(&self) {
        let held = std::mem::take(&mut self.0.borrow_mut().held);
        for tx in &held {
            let _ = self.respond(tx);
        }
    }

    /// What the plugin sent since the last call, as its ops in order.
    pub fn take_ops(&self) -> Vec<TxOp> {
        let mut c = self.0.borrow_mut();
        let from = c.reported.min(c.sent.len());
        c.reported = c.sent.len();
        c.sent[from..].iter().flatten().cloned().collect()
    }

    /// Moves the pointer of `seat`: writes its `pointer_x` and `pointer_y` and publishes them. A pointer chord drag live
    /// on the seat streams an `update` with the new place.
    pub fn set_pointer(&self, seat: u64, x: f64, y: f64) {
        let mut c = self.0.borrow_mut();
        assert!(c.nodes.contains_key(&seat), "the seat exists");
        c.write(seat, "pointer_x", MirrorValue::Double(x));
        c.write(seat, "pointer_y", MirrorValue::Double(y));
        c.publish(vec![
            set_change(seat, "pointer_x", MirrorValue::Double(x)),
            set_change(seat, "pointer_y", MirrorValue::Double(y)),
        ]);
        let updates: Vec<_> = c
            .drags
            .iter()
            .filter(|(_, drag)| drag.seat == seat)
            .map(|(claim, drag)| drag_message(*claim, drag, "update", (x, y)))
            .collect();
        c.queue.extend(updates.into_iter().map(TreeIncoming::PointerChord));
    }

    /// A pointer chord (one that ends in `ButtonN`) pressed or released. Its drag starts at the seat's pointer on `press`
    /// and ends there on `release`, as the compositor's `pointer_chord` signal does.
    pub fn drag(&self, claim: i64, chord: &str, state: &str) {
        let (modifiers, button) = chord.rsplit_once("Button").expect("a pointer chord");
        let mut c = self.0.borrow_mut();
        let seat = c
            .claims
            .iter()
            .find(|held| held.id == claim)
            .expect("a pointer chord claim was made on a seat")
            .seat;
        let at = pointer_at(&c, seat);
        let message = if state == "press" {
            let drag = Drag {
                seat,
                origin: at,
                button: button.parse().expect("a button number"),
                modifiers: modifiers.to_owned(),
            };
            let message = drag_message(claim, &drag, "start", at);
            c.drags.insert(claim, drag);
            message
        } else {
            let drag = c.drags.remove(&claim).expect("a drag is live");
            drag_message(claim, &drag, "end", at)
        };
        c.queue.push(TreeIncoming::PointerChord(message));
    }

    /// The compositor ending a live drag with `cancel`.
    pub fn cancel_drag(&self, claim: i64) {
        let mut c = self.0.borrow_mut();
        let drag = c.drags.remove(&claim).expect("a drag is live");
        let message = drag_message(claim, &drag, "cancel", pointer_at(&c, drag.seat));
        c.queue.push(TreeIncoming::PointerChord(message));
    }

    /// What the link does with a transaction the plugin sends: records it, holds it while [`Compositor::hold`] is set, and
    /// otherwise answers it (see [`Self::respond`]).
    ///
    /// # Errors
    ///
    /// The link is dead, or the transaction meets [`Fault::Disconnect`].
    pub fn land(&self, tx: &TreeTx) -> Result<(), LinkError> {
        {
            let mut c = self.0.borrow_mut();
            if c.dead {
                return Err(LinkError("the compositor closed the link".to_owned()));
            }
            c.sent.push(tx.ops.clone());
            c.landed += 1;
            if c.hold {
                c.held.push(tx.clone());
                return Ok(());
            }
        }
        self.respond(tx)
    }

    /// Answers a transaction that reached the compositor: by the next fault when one is queued, and otherwise by the
    /// compositor's rules ([`Compositor::answer`]).
    fn respond(&self, tx: &TreeTx) -> Result<(), LinkError> {
        let mut c = self.0.borrow_mut();
        // A password check is never refused by the periodic mode: the lock tests want the check to arrive, and its
        // text cannot be sent again.
        let periodic = c.refuse_every > 0
            && c.landed.is_multiple_of(c.refuse_every)
            && c.faults.is_empty()
            && !tx
                .ops
                .iter()
                .any(|op| matches!(op, TxOp::Call { method, .. } if method == "authenticate"));
        let fault = c.faults.pop_front().or_else(|| {
            periodic.then_some(Fault::StaleBase {
                failed_op: Some(-1),
                racing: Vec::new(),
            })
        });
        let mut stall = 0;
        match fault {
            Some(Fault::StaleBase { failed_op, racing }) => {
                let failed_op = failed_op.unwrap_or_else(|| {
                    let changed: Vec<u64> = racing.iter().map(|change| change.node).collect();
                    tx.ops
                        .iter()
                        .position(|op| match op {
                            TxOp::Set { node, .. } | TxOp::Destroy { node } | TxOp::Call { node, .. } => {
                                changed.contains(node)
                            }
                            TxOp::Insert { node, parent, .. } => changed.contains(node) || changed.contains(parent),
                            TxOp::New { .. } | TxOp::Placed { .. } => false,
                        })
                        .map_or(-1, |at| at as i64)
                });
                // The racing batch is published before the refusal and the refusal carries the serial it leaves, as
                // the real frame answers after it publishes.
                for change in &racing {
                    if change.kind == MirrorChangeKind::Destroyed {
                        c.destroy(change.node);
                    } else if let Some(value) = change.value.clone() {
                        c.write(change.node, &change.key, value);
                    }
                }
                // With no racing batch the compositor's serial does not move: the refusal names the serial the plugin's
                // mirror holds already, as a base that is ahead of the compositor's gets.
                if !racing.is_empty() {
                    c.publish(racing);
                }
                let serial = c.serial;
                c.refused += 1;
                c.queue.push(TreeIncoming::Reply(TxReply {
                    serial,
                    applied: false,
                    failed_op,
                    code: "stale-base".to_owned(),
                    removed: Vec::new(),
                }));
                return Ok(());
            }
            Some(Fault::UnknownNode { failed_op, destroyed }) => {
                let removed = c.destroy(destroyed);
                c.publish(vec![MirrorChange {
                    removed,
                    ..change(MirrorChangeKind::Destroyed, destroyed)
                }]);
                let serial = c.serial;
                c.refused += 1;
                c.queue.push(TreeIncoming::Reply(TxReply {
                    serial,
                    applied: false,
                    failed_op,
                    code: "unknown-node".to_owned(),
                    removed: Vec::new(),
                }));
                return Ok(());
            }
            Some(Fault::Refuse { code, failed_op }) => {
                c.refused += 1;
                let serial = c.serial;
                c.queue.push(TreeIncoming::Reply(TxReply {
                    serial,
                    applied: false,
                    failed_op,
                    code: code.to_owned(),
                    removed: Vec::new(),
                }));
                return Ok(());
            }
            Some(Fault::Disconnect) => {
                c.dead = true;
                return Err(LinkError("the compositor closed the link".to_owned()));
            }
            Some(Fault::Late { polls }) => stall = polls,
            None => {}
        }
        c.answer(tx);
        if stall > 0 {
            c.stall = stall;
        }
        Ok(())
    }

    /// Publishes `changes` as a batch of the compositor's own. It changes neither tree: a test that wants the compositor
    /// to hold the values it announces writes them first ([`Self::external_set`] does both).
    pub fn publish(&self, changes: Vec<MirrorChange>) {
        self.0.borrow_mut().publish(changes);
    }

    /// A window that is in the tree already, as at boot. It is server-decorated: the plugin's titlebar frames it.
    pub fn add_window(&self, id: u64, title: &str, app_id: &str) {
        self.add_window_decorated(id, title, app_id, "server");
    }

    /// A window that is in the tree already, with the decoration the compositor negotiated (`client`, `server` or
    /// `none`).
    pub fn add_window_decorated(&self, id: u64, title: &str, app_id: &str, decoration: &str) {
        self.add_node(
            id,
            ROOT,
            "window",
            vec![
                ("app_id", text(app_id)),
                ("decoration", text(decoration)),
                ("height", MirrorValue::Double(300.0)),
                ("title", text(title)),
                ("width", MirrorValue::Double(400.0)),
            ],
        );
    }

    /// A window the compositor maps: created, parented under the root, given its title and app id. It is
    /// server-decorated, as a client that asked for the plugin's frame is.
    pub fn create_window(&self, id: u64, title: &str, app_id: &str) {
        self.create_window_decorated(id, title, app_id, "server");
    }

    /// A window the compositor maps with the decoration it negotiated: `client` for one that draws its own title bar.
    pub fn create_window_decorated(&self, id: u64, title: &str, app_id: &str, decoration: &str) {
        self.add_window_decorated(id, title, app_id, decoration);
        self.publish(vec![
            MirrorChange {
                class: "window".to_owned(),
                ..change(MirrorChangeKind::Created, id)
            },
            MirrorChange {
                parent: ROOT,
                index: 99,
                ..change(MirrorChangeKind::Parented, id)
            },
            set_change(id, "title", text(title)),
            set_change(id, "app_id", text(app_id)),
            set_change(id, "decoration", text(decoration)),
            set_change(id, "width", MirrorValue::Double(400.0)),
            set_change(id, "height", MirrorValue::Double(300.0)),
        ]);
    }

    /// A window the compositor maps with a title and an app id and nothing else: no size and no decoration, as a test
    /// about where the plugin puts a window of no size of its own wants it. It is created, parented under the root and
    /// given its two properties.
    pub fn create_bare_window(&self, id: u64, title: &str, app_id: &str) {
        self.add_node(
            id,
            ROOT,
            "window",
            vec![("title", text(title)), ("app_id", text(app_id))],
        );
        self.publish(vec![
            MirrorChange {
                class: "window".to_owned(),
                ..change(MirrorChangeKind::Created, id)
            },
            MirrorChange {
                parent: ROOT,
                index: 99,
                ..change(MirrorChangeKind::Parented, id)
            },
            set_change(id, "title", text(title)),
            set_change(id, "app_id", text(app_id)),
        ]);
    }

    /// A screen in the tree already, as at boot: named, placed and sized.
    pub fn add_screen(&self, id: u64, name: &str, (x, y, width, height): (f64, f64, f64, f64), primary: bool) {
        self.add_node(
            id,
            ROOT,
            "screen",
            vec![
                ("name", text(name)),
                ("x", MirrorValue::Double(x)),
                ("y", MirrorValue::Double(y)),
                ("width", MirrorValue::Double(width)),
                ("height", MirrorValue::Double(height)),
                ("primary", MirrorValue::Bool(primary)),
            ],
        );
    }

    /// A screen the compositor makes while the plugin runs, as a hotplugged output: created, parented under the root,
    /// then given its name, place, size and primary flag.
    pub fn create_screen(&self, id: u64, name: &str, rect: (f64, f64, f64, f64), primary: bool) {
        let (x, y, width, height) = rect;
        self.add_screen(id, name, rect, primary);
        self.publish(vec![
            MirrorChange {
                class: "screen".to_owned(),
                ..change(MirrorChangeKind::Created, id)
            },
            MirrorChange {
                parent: ROOT,
                index: 99,
                ..change(MirrorChangeKind::Parented, id)
            },
            set_change(id, "name", text(name)),
            set_change(id, "x", MirrorValue::Double(x)),
            set_change(id, "y", MirrorValue::Double(y)),
            set_change(id, "width", MirrorValue::Double(width)),
            set_change(id, "height", MirrorValue::Double(height)),
            set_change(id, "primary", MirrorValue::Bool(primary)),
        ]);
    }

    /// The compositor holds `value` as `key` of `node` and says nothing of it: a value a node has when the plugin boots, or
    /// one a test publishes itself afterwards. It is written by the compositor's write rule (see [`Compositor::write`]),
    /// so a reference names a node that is there and a kind is the schema's.
    ///
    /// # Panics
    ///
    /// The rule refuses the value, or `node` is not in the tree.
    pub fn preset(&self, node: u64, key: &str, value: MirrorValue) {
        let mut c = self.0.borrow_mut();
        assert!(c.nodes.contains_key(&node), "node {node} is in the tree");
        c.write(node, key, value);
    }

    /// The compositor writes a property of its own, by its write rule (see [`Compositor::write`]), and publishes it. It writes the one
    /// property and nothing that goes with it: to move the keyboard focus, which a seat's `focus` and the windows' `focused` flags say
    /// together, use [`Self::focus`].
    pub fn external_set(&self, node: u64, key: &str, value: MirrorValue) {
        self.external_sets(node, vec![(key, value)]);
    }

    /// The compositor gives the keyboard focus to the window `node`. The focus is one fact that a real session states twice, as the first
    /// seat's `focus` and as each window's own `focused`, so both are written, in one published batch: the seat names `node`, `node` is
    /// focused and every other window is not. A test that wrote only a window's flag with [`Self::external_set`] would leave the seat
    /// naming the window that had the focus before, and the two readings of "the focused window" would disagree.
    ///
    /// # Panics
    ///
    /// `node` is not a window of the tree, or the tree has no seat.
    pub fn focus(&self, node: u64) {
        let mut c = self.0.borrow_mut();
        assert!(
            c.nodes.get(&node).is_some_and(|entry| entry.class == "window"),
            "node {node} is a window of the tree"
        );
        let seat = c
            .nodes
            .iter()
            .find(|(_, entry)| entry.class == "seat")
            .map(|(id, _)| *id)
            .expect("the tree has a seat to hold the focus");
        let mut writes = vec![(seat, "focus", MirrorValue::Node(node))];
        for (id, entry) in &c.nodes {
            let held = matches!(entry.props.get("focused"), Some(MirrorValue::Bool(true)));
            if entry.class == "window" && held != (*id == node) {
                writes.push((*id, "focused", MirrorValue::Bool(*id == node)));
            }
        }
        let mut changes = Vec::with_capacity(writes.len());
        for (id, key, value) in writes {
            c.write(id, key, value.clone());
            changes.push(set_change(id, key, value));
        }
        c.publish(changes);
    }

    /// The compositor destroys a window, and its canvases with it.
    pub fn destroy(&self, node: u64) {
        let mut c = self.0.borrow_mut();
        let removed = c.destroy(node);
        c.publish(vec![MirrorChange {
            removed,
            ..change(MirrorChangeKind::Destroyed, node)
        }]);
    }

    /// A pointer event addressed to `node`.
    pub fn pointer(&self, node: u64, kind: &str, x: f64, y: f64, button: u64) {
        self.0.borrow_mut().queue.push(TreeIncoming::Event(TreeEvent {
            frame: 0,
            seq: 0,
            node,
            kind: kind.to_owned(),
            fields: EventFields {
                x,
                y,
                button,
                ..EventFields::default()
            },
        }));
    }

    pub fn answer(&self, token: u64, result: &str, error: &str) {
        self.0.borrow_mut().queue.push(TreeIncoming::Answer {
            token,
            result: result.as_bytes().to_vec(),
            error: error.to_owned(),
        });
    }

    /// The compositor's word that the timed write of `node`'s `property` ended, as `track_ended` carries it.
    pub fn track_ended(&self, node: u64, property: &str, completed: bool, tween: Option<u64>) {
        self.0.borrow_mut().queue.push(TreeIncoming::TrackEnded {
            node,
            property: property.to_owned(),
            completed,
            tween,
        });
    }

    /// Sends the plugin `message` as it is, for a test about what the link may carry and not about any one of its kinds.
    pub fn push(&self, message: TreeIncoming) {
        self.0.borrow_mut().queue.push(message);
    }

    /// What the compositor has said that the plugin has not read yet.
    pub fn queued(&self) -> Vec<TreeIncoming> {
        self.0.borrow().queue.clone()
    }

    pub fn sent_count(&self) -> usize {
        self.0.borrow().sent.len()
    }

    /// The transactions the plugin sent after the first `mark`, each as its ops, refused ones included: `mark` is a
    /// `sent_count` taken before.
    pub fn sent_since(&self, mark: usize) -> Vec<Vec<TxOp>> {
        self.0.borrow().sent.iter().skip(mark).cloned().collect()
    }

    /// The token of every `authenticate` call the plugin sent, refused attempts included, in order.
    pub fn checks(&self) -> Vec<u64> {
        self.0
            .borrow()
            .sent
            .iter()
            .flatten()
            .filter_map(|op| match op {
                TxOp::Call { method, token, .. } if method == "authenticate" => Some(*token),
                _ => None,
            })
            .collect()
    }

    /// Whether any property of any node holds `needle` as text, or inside bytes.
    pub fn holds(&self, needle: &str) -> bool {
        let c = self.0.borrow();
        c.nodes
            .values()
            .flat_map(|entry| entry.props.values())
            .any(|value| match value {
                MirrorValue::Text(held) => held.contains(needle),
                MirrorValue::Bytes(bytes) => bytes.windows(needle.len()).any(|window| window == needle.as_bytes()),
                _ => false,
            })
    }

    /// The ops of the transactions the plugin sent after the first `mark`, in order: `mark` is a `sent_count` taken before.
    pub fn ops_since(&self, mark: usize) -> Vec<TxOp> {
        self.0.borrow().sent.iter().skip(mark).flatten().cloned().collect()
    }

    /// The `(node, method)` of every call the plugin sent, in order.
    pub fn calls(&self) -> Vec<(u64, String)> {
        self.0
            .borrow()
            .sent
            .iter()
            .flatten()
            .filter_map(|op| match op {
                TxOp::Call { node, method, .. } => Some((*node, method.clone())),
                _ => None,
            })
            .collect()
    }

    /// The `apply` calls the plugin sent, in order: the screen node, the request text and the token.
    pub fn applies(&self) -> Vec<(u64, String, u64)> {
        self.0
            .borrow()
            .sent
            .iter()
            .flatten()
            .filter_map(|op| match op {
                TxOp::Call {
                    node,
                    method,
                    text,
                    token,
                    ..
                } if method == "apply" => Some((*node, text.expose().to_owned(), *token)),
                _ => None,
            })
            .collect()
    }

    /// How many `Destroy` ops the plugin sent for `node`.
    pub fn destroys_of(&self, node: u64) -> usize {
        self.0
            .borrow()
            .sent
            .iter()
            .flatten()
            .filter(|op| matches!(op, TxOp::Destroy { node: gone } if *gone == node))
            .count()
    }

    pub fn children(&self, node: u64) -> Vec<u64> {
        self.0
            .borrow()
            .nodes
            .get(&node)
            .map_or_else(Vec::new, |entry| entry.children.clone())
    }

    pub fn number(&self, node: u64, key: &str) -> f64 {
        match self.0.borrow().nodes.get(&node).and_then(|entry| entry.props.get(key)) {
            Some(MirrorValue::Double(value)) => *value,
            _ => 0.0,
        }
    }

    /// `x,y,width,height` of a node, as whole numbers when they are.
    pub fn rect(&self, node: u64) -> String {
        format!(
            "{},{},{},{}",
            self.number(node, "x"),
            self.number(node, "y"),
            self.number(node, "width"),
            self.number(node, "height")
        )
    }

    pub fn flag(&self, node: u64, key: &str) -> Option<bool> {
        match self.0.borrow().nodes.get(&node).and_then(|entry| entry.props.get(key)) {
            Some(MirrorValue::Bool(value)) => Some(*value),
            _ => None,
        }
    }
}

impl TreeLink for FakeCompositor {
    fn attach(&mut self, _version: u64) -> Result<(), LinkError> {
        let mut c = self.0.borrow_mut();
        let attached = Attached {
            epoch: 1,
            root: ROOT,
            serial: c.serial,
        };
        let nodes = c
            .nodes
            .iter()
            .map(|(id, node)| SnapshotNode {
                id: *id,
                parent: node.parent,
                index: c
                    .nodes
                    .get(&node.parent)
                    .and_then(|parent| parent.children.iter().position(|child| child == id))
                    .map_or(0, |at| at as i64),
                class: node.class.clone(),
                title: String::new(),
                app_id: String::new(),
                props: node.props.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            })
            .collect();
        let snapshot = TreeIncoming::Snapshot {
            serial: c.serial,
            chunk: 0,
            last: true,
            nodes,
        };
        c.queue.push(TreeIncoming::Attached(attached));
        c.queue.push(snapshot);
        Ok(())
    }

    fn transact(&mut self, tx: &TreeTx) -> Result<(), LinkError> {
        self.land(tx)
    }

    fn poll(&mut self) -> Result<Vec<TreeIncoming>, LinkError> {
        let mut c = self.0.borrow_mut();
        if c.dead {
            return Err(LinkError("the compositor closed the link".to_owned()));
        }
        if c.stall > 0 {
            c.stall -= 1;
            return Ok(Vec::new());
        }
        Ok(std::mem::take(&mut c.queue))
    }
}

// ---- fixtures and the compositor's side of input ---------------------------------------------------------------------

impl FakeCompositor {
    /// The tree a plugin boots over: the primary screen of `width` by `height` (node 20), one seat `seat0` (21) and the
    /// lock (22).
    pub fn add_desktop(&self, width: f64, height: f64) {
        self.add_node(
            20,
            ROOT,
            "screen",
            vec![
                ("width", MirrorValue::Double(width)),
                ("height", MirrorValue::Double(height)),
                ("primary", MirrorValue::Bool(true)),
            ],
        );
        self.add_node(21, ROOT, "seat", vec![("name", text("seat0"))]);
        self.add_node(22, ROOT, "lock", Vec::new());
    }

    /// A node of `class` under `parent`, in the tree already, as at boot. Its values are written by the compositor's write
    /// rule (see [`Compositor::write`]).
    pub fn add_node(&self, id: u64, parent: u64, class: &str, props: Vec<(&str, MirrorValue)>) {
        self.0.borrow_mut().place(
            id,
            parent,
            class,
            props.into_iter().map(|(key, value)| (key.to_owned(), value)).collect(),
        );
    }

    /// A key sent to `node`, which holds the seat's focus.
    pub fn key(&self, node: u64, key: &str, text: &str, pressed: bool) {
        self.0.borrow_mut().queue.push(TreeIncoming::Event(TreeEvent {
            frame: 0,
            seq: 0,
            node,
            kind: "key".to_owned(),
            fields: EventFields {
                key: key.to_owned(),
                text: text.to_owned(),
                pressed,
                ..EventFields::default()
            },
        }));
    }

    /// The id of the live claim whose call text is `text`, or `None`.
    pub fn find_claim(&self, text: &str) -> Option<i64> {
        self.0
            .borrow()
            .claims
            .iter()
            .find(|claim| claim.text == text)
            .map(|claim| claim.id)
    }

    /// The id of the live claim whose call text is `text` (a device and a line feed when scoped).
    pub fn claim_id(&self, text: &str) -> i64 {
        let c = self.0.borrow();
        c.claims
            .iter()
            .find(|claim| claim.text == text)
            .unwrap_or_else(|| panic!("no live claim for {text:?}; live: {:?}", c.claims))
            .id
    }

    /// The id of the live claim of `kind` (`swipe` or `pinch`) with `fingers` contacts.
    pub fn gesture_claim(&self, kind: &str, fingers: i64) -> i64 {
        let c = self.0.borrow();
        c.claims
            .iter()
            .find(|claim| claim.method == "claim_gesture" && claim.text == kind && claim.second == fingers)
            .unwrap_or_else(|| panic!("no live claim for {kind}{fingers}; live: {:?}", c.claims))
            .id
    }

    /// How many `set` ops the plugin sent with a duration: what an animation is, as opposed to an instant write.
    pub fn timed_sets(&self) -> usize {
        self.0
            .borrow()
            .sent
            .iter()
            .flatten()
            .filter(|op| matches!(op, TxOp::Set { seconds: Some(_), .. }))
            .count()
    }

    /// A claimed chord changing `state` (`press`, `release` or `repeat`).
    pub fn chord(&self, claim: i64, chord: &str, state: &str) {
        self.0
            .borrow_mut()
            .queue
            .push(TreeIncoming::Chord(gnoblin_tree_client::tree_mirror::TreeChord {
                claim,
                chord: chord.to_owned(),
                state: state.to_owned(),
            }));
    }

    /// One phase of the drag of a claimed pointer chord (`start`, `update`, `end` or `cancel`): the pointer is at `at`
    /// and the press was at `from`. `chord` is the claim's text, such as `<Super>Button1`.
    pub fn pointer_chord(&self, claim: i64, chord: &str, phase: &str, from: (f64, f64), at: (f64, f64)) {
        let (modifiers, button) = chord.rsplit_once("Button").expect("a pointer chord");
        self.0.borrow_mut().queue.push(TreeIncoming::PointerChord(
            gnoblin_tree_client::tree_mirror::TreePointerChord {
                claim,
                phase: phase.to_owned(),
                x: at.0,
                y: at.1,
                dx: at.0 - from.0,
                dy: at.1 - from.1,
                button: button.parse().expect("a button number"),
                modifiers: modifiers.to_owned(),
                time: 0,
            },
        ));
    }

    /// A button of a claimed pointer changing `state` (`press` or `release`).
    pub fn pointer_button(&self, claim: i64, button: i64, state: &str) {
        self.0.borrow_mut().queue.push(TreeIncoming::PointerButton(
            gnoblin_tree_client::tree_mirror::TreePointerButton {
                claim,
                button,
                state: state.to_owned(),
                x: 0.0,
                y: 0.0,
                time: 0,
            },
        ));
    }

    /// The texts of the live claims, in the order they were made, a line feed shown as `|`.
    pub fn claimed(&self) -> Vec<String> {
        self.0
            .borrow()
            .claims
            .iter()
            .map(|claim| claim.text.replace('\n', "|"))
            .collect()
    }

    /// One phase of a touchpad gesture the plugin claimed: `kind` is `swipe` or `pinch`.
    #[allow(clippy::too_many_arguments)]
    pub fn gesture(
        &self,
        claim: i64,
        kind: &str,
        fingers: i64,
        phase: &str,
        (dx, dy): (f64, f64),
        scale: f64,
        rotation: f64,
    ) {
        self.0
            .borrow_mut()
            .queue
            .push(TreeIncoming::Gesture(gnoblin_tree_client::tree_mirror::TreeGesture {
                claim,
                kind: kind.to_owned(),
                fingers,
                phase: phase.to_owned(),
                dx,
                dy,
                scale,
                rotation,
            }));
    }

    /// The compositor announces the window `node` as ready: it holds the window out of the picture until the plugin host says it is
    /// placed.
    pub fn ready(&self, node: u64) {
        self.0.borrow_mut().queue.push(TreeIncoming::Event(TreeEvent {
            frame: 0,
            seq: 0,
            node,
            kind: "ready".to_owned(),
            fields: EventFields::default(),
        }));
    }

    /// The compositor's request of a window (`menu`), anchored at `x`, `y`.
    pub fn request(&self, node: u64, name: &str, x: f64, y: f64) {
        self.0.borrow_mut().queue.push(TreeIncoming::Event(TreeEvent {
            frame: 0,
            seq: 0,
            node,
            kind: "request".to_owned(),
            fields: EventFields {
                x,
                y,
                request: name.to_owned(),
                ..EventFields::default()
            },
        }));
    }

    /// The compositor's `move` or `resize` request of a window made while a press of `button` at `x`, `y` (the root's coordinates) holds
    /// the pointer. `edge` is the side or corner a resize names (`bottom_right`), empty for none.
    pub fn drag_request(&self, node: u64, name: &str, edge: &str, x: f64, y: f64, button: u64) {
        self.0.borrow_mut().queue.push(TreeIncoming::Event(TreeEvent {
            frame: 0,
            seq: 0,
            node,
            kind: "request".to_owned(),
            fields: EventFields {
                x,
                y,
                button,
                request: name.to_owned(),
                edge: edge.to_owned(),
                ..EventFields::default()
            },
        }));
    }

    /// The value of a property of a node, as the compositor holds it.
    pub fn value(&self, node: u64, key: &str) -> Option<MirrorValue> {
        self.0
            .borrow()
            .nodes
            .get(&node)
            .and_then(|entry| entry.props.get(key).cloned())
    }

    /// What the fake holds, for a test that reads or changes it as the compositor would (the nodes, the queue of what
    /// the plugin has yet to be told, the transactions it sent).
    pub fn borrow(&self) -> std::cell::Ref<'_, Compositor> {
        self.0.borrow()
    }

    /// The same, for a test that changes it.
    pub fn borrow_mut(&self) -> std::cell::RefMut<'_, Compositor> {
        self.0.borrow_mut()
    }

    /// Every `authenticate` call the plugin sent, with its arguments and the secret text it carried, in order.
    pub fn authentications(&self) -> Vec<SentCall> {
        self.0
            .borrow()
            .sent
            .iter()
            .flatten()
            .filter_map(|op| match op {
                TxOp::Call {
                    node,
                    method,
                    args,
                    token,
                    text,
                } if method == "authenticate" => Some(SentCall {
                    node: *node,
                    method: method.clone(),
                    args: args.clone(),
                    token: *token,
                    text: text.expose().to_owned(),
                }),
                _ => None,
            })
            .collect()
    }
}

// ---- what the XR tests ask of the fake: nodes by class, the ops the plugin sent, and nodes that come and go the way the XR
// program's do (the program is an observer: its seat and controllers are unparented) ----------------------------------

impl FakeCompositor {
    /// The ids of every node of `class`, in id order.
    pub fn ids_of_class(&self, class: &str) -> Vec<u64> {
        self.0
            .borrow()
            .nodes
            .iter()
            .filter(|(_, node)| node.class == class)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The node named `name`, if there is one.
    pub fn named(&self, name: &str) -> Option<u64> {
        self.0
            .borrow()
            .nodes
            .iter()
            .find(|(_, node)| matches!(node.props.get("name"), Some(MirrorValue::Text(text)) if text == name))
            .map(|(id, _)| *id)
    }

    pub fn parent_of(&self, node: u64) -> Option<u64> {
        self.0.borrow().nodes.get(&node).map(|entry| entry.parent)
    }

    pub fn exists(&self, node: u64) -> bool {
        self.0.borrow().nodes.contains_key(&node)
    }

    /// Every transaction the plugin has sent, oldest first.
    pub fn transactions(&self) -> Vec<Vec<TxOp>> {
        self.0.borrow().sent.clone()
    }

    /// Every op the plugin has sent, oldest first.
    pub fn ops(&self) -> Vec<TxOp> {
        self.0.borrow().sent.iter().flatten().cloned().collect()
    }

    /// Forgets what the plugin has sent, so the next assertion sees only what comes after.
    pub fn clear_sent(&self) {
        let mut c = self.0.borrow_mut();
        c.sent.clear();
        c.reported = 0;
    }

    /// How many `Set` ops of `node` the plugin has sent, per key.
    pub fn sets_of(&self, node: u64) -> Vec<String> {
        self.ops()
            .into_iter()
            .filter_map(|op| match op {
                TxOp::Set { node: target, key, .. } if target == node => Some(key),
                _ => None,
            })
            .collect()
    }

    /// A node the XR program makes while the plugin runs: created, optionally parented, with its properties.
    pub fn appear(&self, id: u64, parent: u64, class: &str, props: Vec<(&str, MirrorValue)>) {
        self.add_node(id, parent, class, props.clone());
        let mut changes: Vec<MirrorChange> = vec![MirrorChange {
            class: class.to_owned(),
            ..change(MirrorChangeKind::Created, id)
        }];
        if parent != 0 {
            changes.push(MirrorChange {
                parent,
                index: 99,
                ..change(MirrorChangeKind::Parented, id)
            });
        }
        changes.extend(props.into_iter().map(|(key, value)| set_change(id, key, value)));
        self.publish(changes);
    }

    /// Several properties of one node written in one batch, as the program writes a controller's frame.
    pub fn external_sets(&self, node: u64, writes: Vec<(&str, MirrorValue)>) {
        let mut c = self.0.borrow_mut();
        for (key, value) in &writes {
            c.write(node, key, value.clone());
        }
        c.publish(
            writes
                .into_iter()
                .map(|(key, value)| set_change(node, key, value))
                .collect(),
        );
    }
}
