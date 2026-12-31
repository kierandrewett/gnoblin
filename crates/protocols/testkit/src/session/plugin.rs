//! A stand-in for the plugin a session serves: it holds the tree through the hooks the session was started with, reads
//! the batches the compositor publishes, and writes the answers a real plugin writes to window nodes.
//!
//! It is what makes a toplevel request visible: with a plugin holding the tree the window manager does not act on a
//! client's request, the request becomes an event on the window's node, and the plugin's writes become the client's
//! configure.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_render::transaction::{
    ClassInfo, Code, PropertyInfo, TreeChange, TreeOp, TreeTransaction, TreeValue, ValueType,
};
use gnoblin_secret::SecretText;
use gnoblin_types::NodeId;
use gnoblin_wayland::{TreeBatch, TreeFrameInput, TreeHooks, TreeInput, TreeQueue};

use super::TIMEOUT;

/// A transaction's answer: set once by the queue's reply, which wakes the test waiting for it.
type Answer = (Mutex<Option<Result<(), Code>>>, Condvar);

/// The schema the compositor serves for a window node, as far as a request answer needs it: the three state flags and
/// the size are the plugin's to write, and `close` is a method. The seat's `focus` names the node that has the keyboard.
/// A `buffer` is a node with the picture a plugin rendered.
struct WindowTable;

impl ClassInfo for WindowTable {
    fn has_class(&self, class: &str) -> bool {
        matches!(
            class,
            "node" | "window" | "seat" | "screen" | "view" | "surface" | "buffer"
        )
    }

    fn is_a(&self, class: &str, ancestor: &str) -> bool {
        class == ancestor || (ancestor == "node" && matches!(class, "window" | "view" | "surface" | "buffer"))
    }

    fn property(&self, class: &str, key: &str) -> Option<PropertyInfo> {
        let kind = match (class, key) {
            ("window", "maximised" | "fullscreen" | "minimised" | "report_presented" | "closed")
            | ("node" | "window" | "view" | "surface" | "buffer", "visible" | "input" | "yield_to_windows")
            | ("surface", "placement_override")
            | ("seat", "decorations_available" | "builtin_motion")
            | ("screen", "powered" | "black_out" | "frame_events") => ValueType::Bool,
            ("node" | "window" | "view" | "surface" | "buffer", "x" | "y" | "width" | "height")
            | ("window", "frame_rate") => ValueType::Double,
            ("surface", "stack") | ("window", "linger_ms") => ValueType::Int,
            ("surface" | "screen", "reserve")
            | ("screen", "colour_matrix")
            | ("node" | "window" | "view" | "surface" | "buffer", "pin_offset") => ValueType::ListDouble,
            ("seat", "desktop_workspaces")
            | ("window", "resize_edges")
            | ("node" | "window" | "view" | "surface" | "buffer", "pin") => ValueType::ListText,
            ("node" | "window" | "view" | "buffer", "input_mode")
            | ("node" | "window" | "view" | "surface" | "buffer", "band")
            | ("window", "frame_policy")
            | ("seat", "active_workspace")
            | ("buffer", "label" | "placement") => ValueType::Text,
            ("buffer", "pixels") => ValueType::Bytes,
            ("node" | "window" | "view" | "buffer", "rotation" | "scale") => ValueType::ListDouble,
            ("view", "source") | ("seat", "focus") => ValueType::Node("node".to_owned()),
            _ => return None,
        };
        Some(PropertyInfo {
            kind,
            readonly: false,
            animated: false,
        })
    }

    fn has_method(&self, class: &str, method: &str) -> bool {
        matches!((class, method), ("window", "close" | "release") | ("screen", "apply"))
    }
}

/// The plugin side of a session: its queue and everything the compositor published to it.
#[derive(Clone)]
pub struct Plugin {
    queue: TreeQueue,
    batches: Arc<Mutex<Vec<TreeBatch>>>,
    serial: Arc<AtomicU64>,
    /// The window nodes the stand-in said are placed, once the compositor applied each saying.
    placed: Arc<Mutex<Vec<NodeId>>>,
}

impl Plugin {
    /// A plugin and the hooks that connect it to a session.
    pub fn new() -> (Self, TreeHooks) {
        let queue = TreeQueue::default();
        let batches: Arc<Mutex<Vec<TreeBatch>>> = Arc::default();
        let serial = Arc::new(AtomicU64::new(0));
        let placed: Arc<Mutex<Vec<NodeId>>> = Arc::default();
        // A plugin host says a new window is placed once it has made its writes for it, and the compositor holds the window out of
        // the picture until then. The stand-in has nothing to write, so it says so at once, as a host with nothing to place does.
        let (ready, heard) = mpsc::channel::<NodeId>();
        {
            let queue = queue.clone();
            let serial = Arc::clone(&serial);
            let placed = Arc::clone(&placed);
            thread::spawn(move || {
                for node in heard {
                    let placed = Arc::clone(&placed);
                    queue.submit(
                        serial.load(Ordering::SeqCst),
                        TreeTransaction::new(vec![TreeOp::Placed { node }]),
                        || true,
                        move |_, _| placed.lock().expect("the placed lock is not poisoned").push(node),
                    );
                }
            });
        }
        let hooks = TreeHooks {
            queue: queue.clone(),
            classes: Arc::new(WindowTable),
            publish: {
                let batches = Arc::clone(&batches);
                let serial = Arc::clone(&serial);
                Arc::new(move |batch| {
                    serial.store(batch.serial, Ordering::SeqCst);
                    for event in &batch.events {
                        if matches!(event.event, TreeFrameInput::Ready) {
                            // The thread is gone only when the session is.
                            let _ = ready.send(event.node);
                        }
                    }
                    batches.lock().expect("the batch lock is not poisoned").push(batch);
                })
            },
            ..TreeHooks::default()
        };
        (
            Self {
                queue,
                batches,
                serial,
                placed,
            },
            hooks,
        )
    }

    /// Takes the tree, as a connected plugin does: from now on window requests are the plugin's to decide.
    pub fn attach(&self) {
        self.queue.read(|scene, _| scene.set_holder_attached(true));
    }

    /// Lets go of the tree: window requests go back to the window manager.
    pub fn detach(&self) {
        self.queue.read(|scene, _| scene.set_holder_attached(false));
    }

    /// The tree's root, the node a plugin's own nodes and the windows it stacks hang under.
    #[track_caller]
    pub fn root(&self) -> NodeId {
        let found: Arc<Mutex<Option<NodeId>>> = Arc::default();
        let store = Arc::clone(&found);
        self.queue.read(move |scene, _| {
            *store.lock().expect("the root lock is not poisoned") = scene.root_ids().first().copied();
        });
        wait("the tree's root", || {
            *found.lock().expect("the root lock is not poisoned")
        })
    }

    /// Puts each of `nodes`, in order, last among the children of `parent`, in one transaction: the last one is drawn over
    /// its siblings and is the first a ray meets, which is how a plugin stacks windows and raises one.
    #[track_caller]
    pub fn stack(&self, parent: NodeId, nodes: &[NodeId]) {
        self.run(
            nodes
                .iter()
                .map(|node| TreeOp::Insert {
                    node: *node,
                    parent,
                    index: None,
                })
                .collect(),
        );
    }

    /// The first window node the compositor announced, once it has.
    pub fn window_node(&self) -> Option<NodeId> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.changes)
            .find_map(|change| match change {
                TreeChange::Created { node, class, .. } if class == "window" => Some(*node),
                _ => None,
            })
    }

    /// Waits for the first window node.
    #[track_caller]
    pub fn wait_window_node(&self) -> NodeId {
        wait("a window node", || self.window_node())
    }

    /// Waits until the compositor has applied the stand-in's saying that `node` is placed: its hold has ended, and what the
    /// plugin writes from now on is answered as a write to a placed window.
    #[track_caller]
    pub fn wait_placed(&self, node: NodeId) {
        wait("the window placed", || {
            self.placed
                .lock()
                .expect("the placed lock is not poisoned")
                .contains(&node)
                .then_some(())
        });
    }

    /// Every window node the compositor announced, in the order it did.
    pub fn window_nodes(&self) -> Vec<NodeId> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.changes)
            .filter_map(|change| match change {
                TreeChange::Created { node, class, .. } if class == "window" => Some(*node),
                _ => None,
            })
            .collect()
    }

    /// Waits until `count` window nodes were announced, and returns them in order.
    #[track_caller]
    pub fn wait_window_nodes(&self, count: usize) -> Vec<NodeId> {
        wait(&format!("{count} window node(s)"), || {
            Some(self.window_nodes()).filter(|nodes| nodes.len() >= count)
        })
    }

    /// Every `surface` node the compositor announced whose published `role` is `role` (`popup`, `subsurface` or
    /// `layer`), in the order it announced them.
    pub fn surface_nodes(&self, role: &str) -> Vec<NodeId> {
        let created: Vec<NodeId> = self
            .batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.changes)
            .filter_map(|change| match change {
                TreeChange::Created { node, class, .. } if class == "surface" => Some(*node),
                _ => None,
            })
            .collect();
        created
            .into_iter()
            .filter(|node| self.published(*node, "role") == Some(TreeValue::Text(role.to_owned())))
            .collect()
    }

    /// Waits until `count` surface nodes of `role` were announced, and returns them in order.
    #[track_caller]
    pub fn wait_surface_nodes(&self, role: &str, count: usize) -> Vec<NodeId> {
        wait(&format!("{count} `{role}` surface node(s)"), || {
            Some(self.surface_nodes(role)).filter(|nodes| nodes.len() >= count)
        })
    }

    /// Waits for the first surface node of `role`.
    #[track_caller]
    pub fn wait_surface_node(&self, role: &str) -> NodeId {
        self.wait_surface_nodes(role, 1)[0]
    }

    /// Waits until the compositor announced that `node` is gone.
    #[track_caller]
    pub fn wait_destroyed(&self, node: NodeId) {
        wait(&format!("{node:?} to be destroyed"), || {
            self.batches
                .lock()
                .expect("the batch lock is not poisoned")
                .iter()
                .flat_map(|batch| &batch.changes)
                .any(|change| matches!(change, TreeChange::Destroyed { removed, .. } if removed.contains(&node)))
                .then_some(())
        });
    }

    /// The main seat's node, once the compositor announced it.
    pub fn seat_node(&self) -> Option<NodeId> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.changes)
            .find_map(|change| match change {
                TreeChange::Created { node, class, .. } if class == "seat" => Some(*node),
                _ => None,
            })
    }

    /// Waits for the main seat's node.
    #[track_caller]
    pub fn wait_seat_node(&self) -> NodeId {
        wait("the main seat's node", || self.seat_node())
    }

    /// Declares, as the stock plugin does, whether it draws window decorations: writes the seat's
    /// `decorations_available`.
    #[track_caller]
    pub fn declare_decorations(&self, available: bool) {
        let seat = wait("the main seat's node", || self.seat_node());
        self.write(seat, &[("decorations_available", TreeValue::Bool(available))]);
    }

    /// Tells the compositor, as a plugin does when it switches workspace, which one is active: writes the seat's
    /// `active_workspace`.
    #[track_caller]
    pub fn declare_active_workspace(&self, id: &str) {
        let seat = wait("the main seat's node", || self.seat_node());
        self.write(seat, &[("active_workspace", TreeValue::Text(id.to_owned()))]);
    }

    /// Names the desktop's workspaces, as a plugin that makes workspaces does: writes the seat's `desktop_workspaces`, one
    /// `id:name` item each.
    #[track_caller]
    pub fn declare_workspaces(&self, items: &[&str]) {
        let seat = wait("the main seat's node", || self.seat_node());
        let items = items.iter().map(|item| (*item).to_owned()).collect();
        self.write(seat, &[("desktop_workspaces", TreeValue::ListText(items))]);
    }

    /// Waits until the compositor last published `decorations_available` as `available` on the seat.
    #[track_caller]
    pub fn wait_decorations_declared(&self, available: bool) {
        let seat = wait("the main seat's node", || self.seat_node());
        self.wait_published(seat, "decorations_available", &TreeValue::Bool(available));
    }

    /// The value the compositor last published for `key` on `node`: its last `set`.
    pub fn published(&self, node: NodeId, key: &str) -> Option<TreeValue> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.changes)
            .filter_map(|change| match change {
                TreeChange::Set {
                    node: set,
                    key: name,
                    value,
                } if *set == node && name == key => Some(value.clone()),
                _ => None,
            })
            .next_back()
    }

    /// Every value the compositor published for `key` on `node`, in the order it did.
    pub fn published_all(&self, node: NodeId, key: &str) -> Vec<TreeValue> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.changes)
            .filter_map(|change| match change {
                TreeChange::Set {
                    node: set,
                    key: name,
                    value,
                } if *set == node && name == key => Some(value.clone()),
                _ => None,
            })
            .collect()
    }

    /// Waits until the last value published for `key` on `node` is `value`.
    #[track_caller]
    pub fn wait_published(&self, node: NodeId, key: &str, value: &TreeValue) {
        wait(&format!("{key} = {value:?} on {node:?}"), || {
            (self.published(node, key).as_ref() == Some(value)).then_some(())
        });
    }

    /// The names of the requests the compositor delivered for `node`, in the order they arrived.
    pub fn requests(&self, node: NodeId) -> Vec<&'static str> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.events)
            .filter(|event| event.node == node)
            .filter_map(|event| match &event.event {
                TreeFrameInput::Request(request) | TreeFrameInput::Drag { request, .. } => Some(request.name()),
                TreeFrameInput::Menu { .. } => Some("menu"),
                TreeFrameInput::Workspace { .. } => Some("workspace"),
                _ => None,
            })
            .collect()
    }

    /// The anchors of the `menu` requests the compositor delivered for `node`, in the order they arrived.
    pub fn menu_anchors(&self, node: NodeId) -> Vec<(i32, i32)> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.events)
            .filter(|event| event.node == node)
            .filter_map(|event| match &event.event {
                TreeFrameInput::Menu { x, y } => Some((*x, *y)),
                _ => None,
            })
            .collect()
    }

    /// Waits until `node` has been sent `count` requests named `name`.
    #[track_caller]
    pub fn wait_request(&self, node: NodeId, name: &str, count: usize) {
        wait(&format!("{count} `{name}` request(s)"), || {
            (self.requests(node).iter().filter(|seen| **seen == name).count() >= count).then_some(())
        });
    }

    /// The pointer edges the compositor delivered for `node`, in the order they arrived.
    pub fn inputs(&self, node: NodeId) -> Vec<TreeInput> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.events)
            .filter(|event| event.node == node)
            .filter_map(|event| match &event.event {
                TreeFrameInput::Input(input) => Some(*input),
                _ => None,
            })
            .collect()
    }

    /// Waits until `node` has been sent `count` pointer edges named `name` (`enter`, `motion`, `press`, `release`,
    /// `leave`).
    #[track_caller]
    pub fn wait_input(&self, node: NodeId, name: &str, count: usize) {
        wait(&format!("{count} `{name}` pointer edge(s)"), || {
            (self.inputs(node).iter().filter(|seen| seen.name() == name).count() >= count).then_some(())
        });
    }

    /// Every pointer edge any node has been sent, so a test can prove none reached a plugin that held nothing.
    pub fn input_count(&self) -> usize {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.events)
            .filter(|event| matches!(event.event, TreeFrameInput::Input(_)))
            .count()
    }

    /// Writes `values` to `node` in one transaction, as the plugin answers a request, and waits for it to apply. A
    /// transaction refused as stale because the compositor published meanwhile is built again against the new serial.
    #[track_caller]
    pub fn write(&self, node: NodeId, values: &[(&str, TreeValue)]) {
        let ops = values
            .iter()
            .map(|(key, value)| TreeOp::Set {
                node,
                key: (*key).to_owned(),
                value: value.clone(),
                timing: None,
            })
            .collect();
        self.run(ops);
    }

    /// Writes `values` to `node` in one transaction, as [`Plugin::write`] does, and answers how the compositor took it: the
    /// code of a refusal other than a stale base.
    pub fn try_write(&self, node: NodeId, values: &[(&str, TreeValue)]) -> Result<(), Code> {
        let ops: Vec<TreeOp> = values
            .iter()
            .map(|(key, value)| TreeOp::Set {
                node,
                key: (*key).to_owned(),
                value: value.clone(),
                timing: None,
            })
            .collect();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match self.transact(TreeTransaction::new(ops.clone())) {
                Err(Code::StaleBase) if Instant::now() < deadline => {}
                answer => return answer,
            }
        }
    }

    /// Applies `ops` as one transaction, built again against the new serial when the compositor published meanwhile.
    #[track_caller]
    fn run(&self, ops: Vec<TreeOp>) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match self.transact(TreeTransaction::new(ops.clone())) {
                Ok(()) => return,
                Err(code) => assert!(
                    matches!(code, Code::StaleBase) && Instant::now() < deadline,
                    "the plugin's answer was refused: {code:?}"
                ),
            }
        }
    }

    /// Makes a node of `class` under `parent` (or the root), with `values` written, in one transaction, as a plugin
    /// builds a View or a plain node.
    #[track_caller]
    pub fn create(&self, class: &str, node: NodeId, parent: Option<NodeId>, values: &[(&str, TreeValue)]) {
        let mut ops = vec![TreeOp::New {
            class: class.to_owned(),
            id: node,
        }];
        ops.extend(values.iter().map(|(key, value)| TreeOp::Set {
            node,
            key: (*key).to_owned(),
            value: value.clone(),
            timing: None,
        }));
        if let Some(parent) = parent {
            ops.push(TreeOp::Insert {
                node,
                parent,
                index: None,
            });
        }
        self.run(ops);
    }

    /// Every screen node the compositor announced, in the order it did.
    pub fn screen_nodes(&self) -> Vec<NodeId> {
        self.batches
            .lock()
            .expect("the batch lock is not poisoned")
            .iter()
            .flat_map(|batch| &batch.changes)
            .filter_map(|change| match change {
                TreeChange::Created { node, class, .. } if class == "screen" => Some(*node),
                _ => None,
            })
            .collect()
    }

    /// Waits until `count` screen nodes were announced, and returns them in order.
    #[track_caller]
    pub fn wait_screen_nodes(&self, count: usize) -> Vec<NodeId> {
        wait(&format!("{count} screen node(s)"), || {
            Some(self.screen_nodes()).filter(|nodes| nodes.len() >= count)
        })
    }

    /// Sends `text` as `apply` on a screen node and waits for the compositor's answer: `Ok` when it took effect, the
    /// refusal's text when it did not.
    #[track_caller]
    pub fn apply(&self, node: NodeId, text: &str) -> Result<(), String> {
        static TOKENS: AtomicU64 = AtomicU64::new(1);
        let token = TOKENS.fetch_add(1, Ordering::SeqCst);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let call = TreeTransaction::new(vec![TreeOp::TreeCall {
                node,
                method: "apply".to_owned(),
                args: Vec::new(),
                text: SecretText::new(text),
                token,
            }]);
            match self.transact(call) {
                Ok(()) => break,
                Err(code) => assert!(
                    matches!(code, Code::StaleBase) && Instant::now() < deadline,
                    "the apply call was refused: {code:?}"
                ),
            }
        }
        let answer = wait("the apply answer", || {
            self.batches
                .lock()
                .expect("the batch lock is not poisoned")
                .iter()
                .flat_map(|batch| &batch.answers)
                .find(|answer| answer.token == token)
                .cloned()
        });
        if answer.error.is_empty() {
            Ok(())
        } else {
            Err(answer.error)
        }
    }

    /// Calls `method` on `node`, as the plugin's `window:close()` does.
    #[track_caller]
    pub fn call(&self, node: NodeId, method: &str) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let call = TreeTransaction::new(vec![TreeOp::TreeCall {
                node,
                method: method.to_owned(),
                args: Vec::new(),
                text: SecretText::new(""),
                token: 0,
            }]);
            match self.transact(call) {
                Ok(()) => return,
                Err(code) => assert!(
                    matches!(code, Code::StaleBase) && Instant::now() < deadline,
                    "the plugin's call was refused: {code:?}"
                ),
            }
        }
    }

    /// Submits one transaction against the last published serial and waits for its answer.
    ///
    /// The answer wakes the wait: a test that drives a client right after a write must reach the compositor within the
    /// few milliseconds a frame waits for a configured client's commit, which a 5 ms poll missed most of the time.
    fn transact(&self, transaction: TreeTransaction) -> Result<(), Code> {
        let answer: Arc<Answer> = Arc::default();
        let reply = Arc::clone(&answer);
        self.queue.submit(
            self.serial.load(Ordering::SeqCst),
            transaction,
            || true,
            move |_, result| {
                let (slot, answered) = &*reply;
                *slot.lock().expect("the answer lock is not poisoned") =
                    Some(result.map(|_| ()).map_err(|refusal| refusal.code));
                answered.notify_all();
            },
        );
        let (slot, answered) = &*answer;
        let slot = slot.lock().expect("the answer lock is not poisoned");
        let (mut slot, _) = answered
            .wait_timeout_while(slot, TIMEOUT, |slot| slot.is_none())
            .expect("the answer lock is not poisoned");
        slot.take().expect("never saw the transaction's answer")
    }
}

/// Waits for `check` to produce a value, or fails after the session timeout.
#[track_caller]
fn wait<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "never saw {what}");
        thread::sleep(Duration::from_millis(5));
    }
}
