//! What the tests that run a plugin against a real compositor share: a real Wayland client that maps toplevels with a
//! buffer, and the scene read back through a tree observer connection, so a test asserts what the compositor holds and
//! not what the plugin believes.
//!
//! Each test crate uses its own part of this, so what one does not call is not dead.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gnoblin_client::Client;
use gnoblin_client::unix::UnixTransport;
use gnoblin_proto::tree::snapshot_node;
use gnoblin_proto::tree::tree::{AttachArgs, AttachedPayload, ChangesPayload, SnapshotPayload};
use gnoblin_proto::{Envelope, Kind, Version, read_frame, write_frame};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1, zwp_keyboard_shortcuts_inhibitor_v1,
};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1, xdg_wm_dialog_v1};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::toplevel_icon::v1::client::{xdg_toplevel_icon_manager_v1, xdg_toplevel_icon_v1};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

pub mod elf;
pub mod frames;
pub mod lock_session;
pub mod wayland_lock;

/// The provider slots of the stock desktop, as the core library gets them: std's window manager, and a dialog provider in place
/// of the bundled `system-dialogs` plugin (the plain test dialogs, served on a thread of their own). The in-process sessions of these
/// suites run them.
pub fn stock_providers() -> gnoblin_compositor::providers::ProviderSlots {
    let slots = gnoblin_compositor::providers::ProviderSlots::new();
    slots
        .set_window_manager(|| Box::<gnoblin_std_wm::Fallback>::default())
        .expect("the slot is free");
    slots
        .set_ui(gnoblin_compositor::providers::ui_thread(), || {
            Box::new(gnoblin_dialog_api::testing::plain(1280, 800))
        })
        .expect("the slot is free");
    slots
}
pub mod native_plugin;

/// Ends a thread a harness started (the compositor's, the plugin's) and returns what it returned.
///
/// A panic of the thread (an `expect` of the plugin that could not attach, of the compositor that stopped with an error) is the test's
/// failure, so it is raised again here with the thread's own message, which `let _ = thread.join()` throws away: a green test would then
/// have run with no plugin, or over a compositor that had died. The one case that returns `None` is a test already unwinding: a panic
/// out of a destructor then aborts the whole test process, every other test of the binary with it, so the thread's panic, which its
/// own hook has printed, stays what is reported. A harness calls this from its explicit `finish` on the way out of a test and from
/// its `Drop`, which is the same call.
pub fn join_worker<T>(thread: std::thread::JoinHandle<T>) -> Option<T> {
    match thread.join() {
        Ok(value) => Some(value),
        Err(payload) => {
            if !std::thread::panicking() {
                std::panic::resume_unwind(payload);
            }
            None
        }
    }
}

// ---- the scene, read as an observer ------------------------------------------------------------------------------

fn version() -> Version {
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    Version::new(major, minor, patch)
}

/// One window as the compositor's tree holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: u64,
    pub app_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Attaches a fresh observer connection and reads its snapshot. The stream goes on to carry the compositor's changes.
fn attach_observer(ipc: &Path) -> (UnixStream, Vec<snapshot_node::Properties>) {
    let (stream, nodes, _serial) = observe_at(ipc);
    (stream, nodes)
}

/// [`attach_observer`], and the serial the attach was answered at.
fn observe_at(ipc: &Path) -> (UnixStream, Vec<snapshot_node::Properties>, u64) {
    attach_at(ipc, "observer")
}

/// Attaches a fresh connection in `mode` (`observer`, or `holder`, which holds the tree as a plugin host does) and reads its
/// snapshot. Returns the stream, the nodes and the serial the attach was answered at.
fn attach_at(ipc: &Path, mode: &str) -> (UnixStream, Vec<snapshot_node::Properties>, u64) {
    let transport = UnixTransport::connect(ipc).expect("the session is listening");
    let mut stream = Client::connect(transport, version())
        .expect("the handshake")
        .into_inner()
        .into_stream()
        .expect("the handshaken socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("a read deadline");
    write_frame(
        &mut stream,
        &Envelope::request_message(
            "tree",
            "attach",
            1,
            &AttachArgs {
                version: 1,
                mode: mode.to_owned(),
            },
        ),
    )
    .expect("the attach");
    let attached: AttachedPayload = read_frame(&mut stream)
        .expect("the attach reply frame")
        .expect("an attach reply")
        .payload_as()
        .expect("the attach payload decodes");
    let mut nodes: Vec<snapshot_node::Properties> = Vec::new();
    loop {
        let chunk: SnapshotPayload = read_frame(&mut stream)
            .expect("a snapshot frame")
            .expect("a snapshot chunk")
            .payload_as()
            .expect("the chunk decodes");
        nodes.extend(chunk.nodes);
        if chunk.last {
            break;
        }
    }
    (stream, nodes, attached.serial)
}

/// Every node of the compositor's tree, read through a fresh observer connection.
pub fn snapshot(ipc: &Path) -> Vec<snapshot_node::Properties> {
    attach_observer(ipc).1
}

/// The serial the tree is at, read through a fresh observer connection. It advances with every change batch the
/// compositor publishes, so two reads that agree saw a tree that did not change.
pub fn tree_serial(ipc: &Path) -> u64 {
    observe_at(ipc).2
}

/// Whether the seat's device list holds a device whose name contains `name`.
pub fn seat_has_device(ipc: &Path, name: &str) -> bool {
    snapshot(ipc).iter().any(|node| {
        node.class == "seat"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "device" && prop.value_texts.iter().any(|item| item.contains(name)))
    })
}

/// Plugs a keyboard into a headless session and waits until the seat lists it, so that a plugin that starts afterwards
/// finds it in `gnoblin.input.devices`. A headless session has no input device of its own, and a device setting such
/// as `Keyboard.repeatDelay` is written through one.
pub fn plug_keyboard(input: &gnoblin_compositor::InputTap, ipc: &Path) {
    use gnoblin_backend::{DeviceInfo, DeviceKind, InputEvent};
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !input.inject(InputEvent::DeviceAdded {
        device: DeviceInfo::new(gnoblin_types::DeviceId::new(7), "Test keyboard", DeviceKind::Keyboard),
    }) {
        assert!(std::time::Instant::now() < deadline, "the session never took input");
        std::thread::sleep(Duration::from_millis(5));
    }
    while !seat_has_device(ipc, "Test keyboard") {
        assert!(
            std::time::Instant::now() < deadline,
            "the seat never listed the keyboard"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Takes the session lock the way the screensaver service does: an observer's `lock` call on the lock node.
pub fn take_lock(ipc: &Path) {
    let (mut stream, nodes, serial) = observe_at(ipc);
    let lock = nodes
        .iter()
        .find(|node| node.class == "lock")
        .expect("the tree has a lock node")
        .id;
    write_frame(
        &mut stream,
        &Envelope::request_message(
            "tree",
            "transact",
            10,
            &gnoblin_proto::tree::tree::TransactArgs {
                base_serial: serial,
                serial: serial + 1,
                ops: vec![gnoblin_proto::tree::op::Properties {
                    kind: "call".to_owned(),
                    node: lock,
                    method: "lock".to_owned(),
                    ..Default::default()
                }],
            },
        ),
    )
    .expect("the lock call");
    // The reply comes after any change the transaction made; the call changes nothing, so it is the next reply.
    loop {
        let envelope = read_frame(&mut stream)
            .expect("a frame")
            .expect("the session answers the lock call");
        if envelope.member == "transact" {
            let reply: gnoblin_proto::tree::tree::ReplyPayload = envelope.payload_as().expect("the reply decodes");
            assert!(reply.applied, "an observer takes the lock: {reply:?}");
            return;
        }
    }
}

/// A connection that holds the tree as a plugin host does, until [`TreeHold::release`]: meanwhile the session's own plugin host is
/// refused the tree (`plugin-already-attached`). It makes one node, so that its release can be seen: the compositor reaps the nodes
/// of a holder once it has let go of the hold.
pub struct TreeHold {
    stream: UnixStream,
    node: u64,
}

impl TreeHold {
    /// Takes the tree and makes the node.
    pub fn take(ipc: &Path) -> Self {
        use gnoblin_proto::tree::op::Properties as Op;
        use gnoblin_proto::tree::tree::{ReplyPayload, TransactArgs};
        let (mut stream, _, serial) = attach_at(ipc, "holder");
        // An id of the plugins' range, below the compositor's.
        let node = (1 << 32) | 1;
        write_frame(
            &mut stream,
            &Envelope::request_message(
                "tree",
                "transact",
                2,
                &TransactArgs {
                    base_serial: serial,
                    serial: serial + 1,
                    ops: vec![Op {
                        kind: "new".to_owned(),
                        id: node,
                        class: "node".to_owned(),
                        ..Default::default()
                    }],
                },
            ),
        )
        .expect("the transaction");
        loop {
            let envelope = read_frame(&mut stream)
                .expect("a frame")
                .expect("the session answers the transaction");
            if envelope.member == "transact" {
                let reply: ReplyPayload = envelope.payload_as().expect("the reply decodes");
                assert!(reply.applied, "the holder makes its node: {reply:?}");
                break;
            }
        }
        assert!(
            snapshot(ipc).iter().any(|seen| seen.id == node),
            "the holder's node is in the tree"
        );
        Self { stream, node }
    }

    /// Closes the connection and waits until the compositor has let go of the hold: the node is gone from the tree.
    pub fn release(self, ipc: &Path) {
        let Self { stream, node } = self;
        drop(stream);
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while snapshot(ipc).iter().any(|seen| seen.id == node) {
            assert!(
                std::time::Instant::now() < deadline,
                "the compositor never let go of the closed connection's hold"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Unlocks the locked session the way a lock screen does: a connection that holds the tree asks the compositor to check
/// `password` (the lock node's `authenticate`) and waits until the lock's state is `not-locked`. The connection is dropped
/// afterwards, so the tree is free again. Panics when the session is not unlocked within a minute.
pub fn unlock_as_a_lock_screen(ipc: &Path, password: &str) {
    use gnoblin_proto::tree::op::Properties as Op;
    use gnoblin_proto::tree::tree::{ReplyPayload, TransactArgs};
    let (mut stream, nodes, mut serial) = attach_at(ipc, "holder");
    let lock = nodes
        .iter()
        .find(|node| node.class == "lock")
        .expect("the tree has a lock node")
        .id;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut unlocked = false;
    // The compositor writes the lock's own state, so a transaction on an older serial is refused `stale-base` and sent
    // again on the newer one, as a plugin does.
    let mut request = 30;
    let mut asked = false;
    while !unlocked {
        assert!(std::time::Instant::now() < deadline, "the session never unlocked");
        if !asked {
            request += 1;
            write_frame(
                &mut stream,
                &Envelope::request_message(
                    "tree",
                    "transact",
                    request,
                    &TransactArgs {
                        base_serial: serial,
                        serial: serial + 1,
                        ops: vec![Op {
                            kind: "call".to_owned(),
                            node: lock,
                            method: "authenticate".to_owned(),
                            text: password.to_owned(),
                            ..Default::default()
                        }],
                    },
                ),
            )
            .expect("the authenticate call");
            asked = true;
        }
        let envelope = read_frame(&mut stream).expect("a frame").expect("the session answers");
        match envelope.member.as_str() {
            "changes" => {
                let batch: ChangesPayload = envelope.payload_as().expect("the changes decode");
                serial = serial.max(batch.serial);
                unlocked |= batch
                    .changes
                    .iter()
                    .any(|change| change.node == lock && change.key == "state" && change.value_text == "not-locked");
            }
            "transact" => {
                let reply: ReplyPayload = envelope.payload_as().expect("the reply decodes");
                serial = serial.max(reply.serial);
                if !reply.applied {
                    assert_eq!(
                        reply.code, "stale-base",
                        "the lock screen asks for the check: {reply:?}"
                    );
                    asked = false;
                }
            }
            _ => {}
        }
    }
}

/// What an observer saw the compositor publish: how many values were set, by the class and the key of the node.
pub type ChangeCounts = Arc<Mutex<BTreeMap<String, u64>>>;

/// Attaches an observer that stays attached and counts what the compositor publishes from now on: each `set` by
/// `class.key`, and each node created or destroyed by `class`. The counts are what every plugin of the session is sent too.
pub fn count_changes(ipc: &Path) -> ChangeCounts {
    let (stream, _nodes) = attach_observer(ipc);
    stream.set_read_timeout(None).expect("no read deadline");
    let counts: ChangeCounts = Arc::default();
    let held = Arc::clone(&counts);
    let mut reader = stream;
    std::thread::Builder::new()
        .name("change-counter".to_owned())
        .spawn(move || {
            while let Ok(Some(envelope)) = read_frame(&mut reader) {
                if !matches!(envelope.kind, Some(Kind::Event(_))) || envelope.member != "changes" {
                    // Every other message an observer is sent counts by its member: a plugin is sent them too.
                    *held
                        .lock()
                        .expect("the change counts")
                        .entry(format!("message {}", envelope.member))
                        .or_insert(0) += 1;
                    continue;
                }
                let Some(batch) = envelope.payload_as::<ChangesPayload>() else {
                    continue;
                };
                let mut counts = held.lock().expect("the change counts");
                *counts.entry("message changes".to_owned()).or_insert(0) += 1;
                for change in batch.changes {
                    let name = match change.kind.as_str() {
                        "set" => format!("set {}.{}", change.class, change.key),
                        other => format!("{other} {}", change.class),
                    };
                    *counts.entry(name).or_insert(0) += 1;
                }
            }
        })
        .expect("the change counter thread");
    counts
}

/// Every rectangle a [`Watcher`] saw published, with the app id of its window, in order.
type Shapes = Arc<Mutex<Vec<(String, (f64, f64, f64, f64))>>>;

/// An observer that stays attached and follows the compositor's changes, so what it reports is what the compositor
/// has published up to now and not what a snapshot taken in one of its frames happened to hold. A window's `x`
/// and `y` that the compositor itself places (no plugin host holds the tree) reach an observer only as changes.
pub struct Watcher {
    windows: Arc<Mutex<BTreeMap<u64, Window>>>,
    history: Arc<Mutex<Vec<(String, f64, f64)>>>,
    shapes: Shapes,
    stream: UnixStream,
}

impl Watcher {
    pub fn attach(ipc: &Path) -> Self {
        let (stream, nodes) = attach_observer(ipc);
        stream.set_read_timeout(None).expect("no read deadline");
        let windows: Arc<Mutex<BTreeMap<u64, Window>>> = Arc::new(Mutex::new(
            nodes
                .iter()
                .filter(|node| node.class == "window")
                .map(|node| (node.id, window_of(node)))
                .collect(),
        ));
        let history: Arc<Mutex<Vec<(String, f64, f64)>>> = Arc::default();
        let shapes: Shapes = Arc::default();
        let (mut reader, held, kept, drawn) = (
            stream.try_clone().expect("a second handle"),
            Arc::clone(&windows),
            Arc::clone(&history),
            Arc::clone(&shapes),
        );
        std::thread::Builder::new()
            .name("scene-watcher".to_owned())
            .spawn(move || {
                while let Ok(Some(envelope)) = read_frame(&mut reader) {
                    if !matches!(envelope.kind, Some(Kind::Event(_))) || envelope.member != "changes" {
                        continue;
                    }
                    let Some(batch) = envelope.payload_as::<ChangesPayload>() else {
                        continue;
                    };
                    let mut windows = held.lock().expect("the window table");
                    let mut touched: Vec<u64> = Vec::new();
                    let mut reshaped: Vec<u64> = Vec::new();
                    for change in batch.changes {
                        match change.kind.as_str() {
                            "created" if change.class == "window" => {
                                windows.insert(
                                    change.node,
                                    Window {
                                        id: change.node,
                                        app_id: String::new(),
                                        x: 0.0,
                                        y: 0.0,
                                        width: 0.0,
                                        height: 0.0,
                                    },
                                );
                            }
                            "set" => {
                                if let Some(window) = windows.get_mut(&change.node) {
                                    match change.key.as_str() {
                                        "app_id" => window.app_id = change.value_text,
                                        "x" => {
                                            window.x = change.value_double;
                                            touched.push(change.node);
                                        }
                                        "y" => {
                                            window.y = change.value_double;
                                            touched.push(change.node);
                                        }
                                        "width" => {
                                            window.width = change.value_double;
                                            reshaped.push(change.node);
                                        }
                                        "height" => {
                                            window.height = change.value_double;
                                            reshaped.push(change.node);
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            "destroyed" => {
                                windows.remove(&change.node);
                                for gone in change.removed {
                                    windows.remove(&gone);
                                }
                            }
                            _ => {}
                        }
                    }
                    // One entry for each window whose place the batch changed, after the whole batch: a window
                    // moved in `x` and `y` at once is one move.
                    // One shape for each window whose rectangle the batch changed, after the whole batch.
                    reshaped.extend(touched.iter().copied());
                    reshaped.sort_unstable();
                    reshaped.dedup();
                    let mut drawn = drawn.lock().expect("the shape history");
                    for id in reshaped {
                        if let Some(window) = windows.get(&id) {
                            drawn.push((window.app_id.clone(), (window.x, window.y, window.width, window.height)));
                        }
                    }
                    drop(drawn);
                    let mut kept = kept.lock().expect("the placement history");
                    for id in touched {
                        let Some(window) = windows.get(&id) else {
                            continue;
                        };
                        let last = kept.iter().rev().find(|(app_id, ..)| *app_id == window.app_id);
                        if last.map(|(_, x, y)| (*x, *y)) != Some((window.x, window.y)) {
                            kept.push((window.app_id.clone(), window.x, window.y));
                        }
                    }
                }
            })
            .expect("the watcher thread");
        Self {
            windows,
            history,
            shapes,
            stream,
        }
    }

    /// The windows as published so far.
    pub fn scene(&self) -> Vec<Window> {
        self.windows
            .lock()
            .expect("the window table")
            .values()
            .cloned()
            .collect()
    }

    /// Every rectangle (`x`, `y`, `width`, `height`) the compositor has published for the window with `app_id`, one for each change
    /// batch that moved or resized it, in order.
    pub fn shapes(&self, app_id: &str) -> Vec<(f64, f64, f64, f64)> {
        self.shapes
            .lock()
            .expect("the shape history")
            .iter()
            .filter(|(held, _)| held == app_id)
            .map(|(_, rect)| *rect)
            .collect()
    }

    /// Every place the compositor has published for the window with `app_id`, in order, without repeats.
    pub fn places(&self, app_id: &str) -> Vec<(f64, f64)> {
        self.history
            .lock()
            .expect("the placement history")
            .iter()
            .filter(|(held, ..)| held == app_id)
            .map(|(_, x, y)| (*x, *y))
            .collect()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Ends the reader thread, which is blocked on the stream.
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// A window of a snapshot, with the values it carries.
fn window_of(node: &snapshot_node::Properties) -> Window {
    let value = |key: &str| {
        node.props
            .iter()
            .find(|prop| prop.key == key)
            .map_or(0.0, |prop| prop.value_double)
    };
    Window {
        id: node.id,
        app_id: node.app_id.clone(),
        x: value("x"),
        y: value("y"),
        width: value("width"),
        height: value("height"),
    }
}

/// How many screens the compositor's tree holds. A session that has none places no window by its own policy.
pub fn screens(ipc: &Path) -> usize {
    snapshot(ipc).iter().filter(|node| node.class == "screen").count()
}

/// Every window of the compositor's tree. A value at its default is not carried in a snapshot, so it reads as zero.
pub fn scene(ipc: &Path) -> Vec<Window> {
    snapshot(ipc)
        .iter()
        .filter(|node| node.class == "window")
        .map(window_of)
        .collect()
}

/// Whether the compositor's tree holds `key` true on the window of `app_id`. A value at its default is not carried in a
/// snapshot, so it reads as false.
pub fn flag_of(ipc: &Path, app_id: &str, key: &str) -> bool {
    snapshot(ipc)
        .iter()
        .filter(|node| node.class == "window" && node.app_id == app_id)
        .any(|node| node.props.iter().any(|prop| prop.key == key && prop.value_bool))
}

/// The spots of the windows by app id.
pub fn spots(windows: &[Window]) -> BTreeMap<String, (f64, f64)> {
    windows
        .iter()
        .map(|window| (window.app_id.clone(), (window.x, window.y)))
        .collect()
}

/// The node ids of the windows by app id.
pub fn ids(windows: &[Window]) -> BTreeMap<String, u64> {
    windows
        .iter()
        .map(|window| (window.app_id.clone(), window.id))
        .collect()
}

// ---- real Wayland windows ----------------------------------------------------------------------------------------

/// The `xdg_toplevel` state a configure carries when the window is fullscreen.
pub const STATE_FULLSCREEN: u32 = 2;

/// The `xdg_toplevel` state a configure carries when the window has the keyboard (`activated`).
pub const STATE_ACTIVATED: u32 = 4;

/// The `xdg_toplevel` state a configure carries when the window is maximised.
pub const STATE_MAXIMIZED: u32 = 1;

/// The `xdg_toplevel` states a configure carries for a window tiled on each edge.
pub const STATE_TILED_LEFT: u32 = 5;
pub const STATE_TILED_RIGHT: u32 = 6;
pub const STATE_TILED_TOP: u32 = 7;
pub const STATE_TILED_BOTTOM: u32 = 8;

/// What a client's drag and drop has been told: as the target (its data device) and as the source (its data sources).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragLog {
    /// `wl_data_device.enter` events: a drag came over one of the client's surfaces.
    pub entered: u32,
    /// `wl_data_device.leave` events.
    pub left: u32,
    /// `wl_data_device.drop` events: a drag was let go over one of its surfaces.
    pub dropped: u32,
    /// `wl_data_source.dnd_drop_performed` events: its drag was dropped on a target that accepted it.
    pub drop_performed: u32,
    /// `wl_data_source.cancelled` events: its drag ended without a drop.
    pub cancelled: u32,
}

/// What the pointer of a Wayland client has been told, shared so that a test can read it inside a wait that holds the
/// client. The compositor gives a client the pointer events of the windows it owns, and withholds the press of a
/// button that a claimed chord takes for the plugin, so a press that this client heard is one nobody claimed.
#[derive(Clone, Default)]
pub struct PointerLog {
    presses: Arc<AtomicU32>,
    over: Arc<AtomicBool>,
    /// The protocol id of the surface the pointer is over, 0 for none.
    surface: Arc<AtomicU32>,
    events: Arc<Mutex<Vec<PointerEvent>>>,
}

/// One event the compositor sent a client's pointer (`wl_pointer`), without its arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerEvent {
    Enter,
    Leave,
    Motion,
    Press,
    Release,
}

impl PointerLog {
    /// Every event the pointer has been told, oldest first; `wl_pointer.frame` and the axis events are left out.
    pub fn events(&self) -> Vec<PointerEvent> {
        self.events.lock().expect("the pointer log").clone()
    }

    /// How many button presses the compositor has given the client.
    pub fn presses(&self) -> u32 {
        self.presses.load(Ordering::SeqCst)
    }

    /// Whether the compositor has the pointer over one of the client's windows.
    pub fn over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// The protocol id of the client's surface the pointer is over (`wl_pointer.enter`), 0 when it is over none.
    pub fn surface(&self) -> u32 {
        self.surface.load(Ordering::SeqCst)
    }
}

/// The keys the compositor has given the client's keyboard, shared like [`PointerLog`]. The compositor withholds the
/// final key of a chord that a plugin claimed, so a key this client heard is one nobody claimed. The modifiers are heard
/// either way: they are not the chord until the key that ends it comes.
#[derive(Clone, Default)]
pub struct KeyLog {
    pressed: Arc<Mutex<Vec<u32>>>,
    /// How many times the keyboard has entered one of the client's windows (`wl_keyboard.enter`).
    entered: Arc<AtomicU32>,
    /// Whether the keyboard is on one of the client's windows now: entered and not left.
    holding: Arc<AtomicBool>,
}

impl KeyLog {
    /// How many times the compositor has given the client's window the keyboard (`wl_keyboard.enter`).
    pub fn entered(&self) -> u32 {
        self.entered.load(Ordering::SeqCst)
    }

    /// Whether the keyboard is on one of the client's windows now.
    pub fn holding(&self) -> bool {
        self.holding.load(Ordering::SeqCst)
    }

    /// The evdev codes of the key presses the client was given, oldest first.
    pub fn pressed(&self) -> Vec<u32> {
        self.pressed.lock().expect("the key log").clone()
    }
}

/// What the client has heard from the compositor.
#[derive(Default)]
pub struct App {
    /// The serial of the last pointer button press the client was sent, which is what earns an activation token.
    serial: u32,
    /// How many frame callbacks (`wl_surface.frame`) the compositor has called back.
    frames: u32,
    /// The seat's pointer, once the client asked for it.
    pointer: Option<wl_pointer::WlPointer>,
    /// The cursor shape the client names each time the pointer enters one of its surfaces, and the device it names it
    /// through ([`Mapper::show_shape`]).
    shape: Option<(
        wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
        wp_cursor_shape_device_v1::Shape,
    )>,
    /// The serial of the last `wl_pointer.enter` the client was sent, which names its cursor requests.
    enter_serial: u32,
    /// The token an activation token object delivered.
    token: Option<String>,
    /// The size and the states of each toplevel's last configure, by the toplevel's protocol id.
    configures: BTreeMap<u32, (i32, i32, Vec<u32>)>,
    /// Every configure each toplevel received, in order, by the toplevel's protocol id.
    configure_log: BTreeMap<u32, Vec<(i32, i32, Vec<u32>)>>,
    /// How many configures each toplevel received before it attached its first buffer, by the toplevel's protocol id.
    configures_before_buffer: BTreeMap<u32, usize>,
    /// The bounds of the last `configure_bounds` each toplevel received, by the toplevel's protocol id.
    bounds: BTreeMap<u32, (i32, i32)>,
    /// The toplevels the compositor asked to close (`xdg_toplevel.close`), by protocol id, in order.
    close_requests: Vec<u32>,
    /// The modes the compositor told each `zxdg_toplevel_decoration_v1`, in order, by the decoration object's id.
    decorations: BTreeMap<u32, Vec<zxdg_toplevel_decoration_v1::Mode>>,
    /// What the pointer has been told, once the client listens to it.
    log: PointerLog,
    /// The seat's keyboard, once the client asked for the seat.
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// What the keyboard has been told.
    keys: KeyLog,
    /// How many `wl_surface.enter` events each surface was sent, by the surface's protocol id.
    surface_enters: BTreeMap<u32, u32>,
    /// What the client's drag and drop has been told.
    drag: DragLog,
    /// The size of the last configure a layer surface of the client received.
    layer_size: Option<(u32, u32)>,
    /// Whether the compositor has granted the client's shortcuts inhibitor (`active`) and not revoked it since (`inactive`).
    inhibiting: bool,
    /// Every place (`x`, `y`, `width`, `height`) each popup was configured at, in order, by the popup's protocol id.
    popup_configures: BTreeMap<u32, Vec<(i32, i32, i32, i32)>>,
}

/// A picture a client keeps and redraws parts of ([`Mapper::canvas`]).
pub struct Canvas {
    file: std::fs::File,
    buffer: wl_buffer::WlBuffer,
    width: i32,
    height: i32,
}

/// A Wayland client that maps toplevels with a buffer, as an application does.
pub struct Mapper {
    _connection: Connection,
    queue: EventQueue<App>,
    app: App,
    qh: QueueHandle<App>,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    wm_base: xdg_wm_base::XdgWmBase,
    globals: GlobalList,
    /// The decoration mode the windows ask for (`xdg-decoration`) before they first commit: server-side as a GTK or Qt
    /// client that wants the plugin's title bar does, client-side as foot does. None binds no decoration object.
    asks: Option<zxdg_toplevel_decoration_v1::Mode>,
    /// Whether every window asks to be fullscreen (`xdg_toplevel.set_fullscreen`) before its first commit.
    opens_fullscreen: bool,
    /// The colour (`0xAARRGGBB`, premultiplied) every buffer the client attaches is filled with: 0 leaves them transparent.
    fill: u32,
    /// The window geometry (`xdg_surface.set_window_geometry`: x, y, width, height in surface coordinates) every window
    /// sets before its first buffer, as a client that draws a title bar outside its main surface does.
    geometry: Option<(i32, i32, i32, i32)>,
    /// What the windows draw outside their window geometry: the first buffer's size less the geometry's.
    margin: (i32, i32),
    seat: Option<wl_seat::WlSeat>,
    /// The protocol objects of every window mapped, kept so they stay mapped.
    windows: Vec<(
        wl_surface::WlSurface,
        xdg_surface::XdgSurface,
        xdg_toplevel::XdgToplevel,
    )>,
    /// The decoration object of each window, in the order they were mapped; none for a window mapped without one.
    decorations: Vec<Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>>,
    /// The outputs the client bound, so it is told which of them its surfaces are on.
    outputs: Vec<wl_output::WlOutput>,
    /// The `xdg_dialog_v1` objects the client made, kept so they live until the client goes.
    dialogs: Vec<xdg_dialog_v1::XdgDialogV1>,
    /// The `xdg_toplevel_icon_v1` objects the client made, kept as GTK 4 keeps its windows' icons, until the client goes.
    icons: Vec<xdg_toplevel_icon_v1::XdgToplevelIconV1>,
    /// The `ext_background_effect_surface_v1` object of each window that asked for a blur region, by its number.
    blur_effects: BTreeMap<usize, ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1>,
    /// The data device manager and the seat's data device, once the client takes part in drag and drop.
    data: Option<(
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_device::WlDataDevice,
    )>,
    /// The data sources of the drags the client started, kept until the client goes.
    sources: Vec<wl_data_source::WlDataSource>,
    /// The bars the client mapped ([`Mapper::map_bar`]), kept so they stay mapped.
    bars: Vec<(
        zwlr_layer_shell_v1::ZwlrLayerShellV1,
        wl_surface::WlSurface,
        zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    )>,
    /// The shortcuts inhibitors the client holds ([`Mapper::inhibit_shortcuts`]), kept until the client goes.
    inhibitors: Vec<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1>,
    /// The popups the client mapped ([`Mapper::map_popup`]), kept so they stay mapped.
    popups: Vec<(wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_popup::XdgPopup)>,
    /// How many configures of each window [`Mapper::answer_in_cells`] has answered, by the window's number.
    answered: BTreeMap<usize, usize>,
}

impl Mapper {
    pub fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<App>(&connection).expect("the global list");
        let qh = queue.handle();
        let compositor = globals
            .bind(&qh, 1..=1, ())
            .expect("the session advertises wl_compositor");
        let shm = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_shm");
        let wm_base = globals
            .bind(&qh, 1..=6, ())
            .expect("the session advertises xdg_wm_base");
        Self {
            _connection: connection,
            queue,
            app: App::default(),
            qh,
            compositor,
            shm,
            wm_base,
            globals,
            seat: None,
            windows: Vec::new(),
            asks: None,
            opens_fullscreen: false,
            fill: 0,
            geometry: None,
            margin: (0, 0),
            decorations: Vec::new(),
            outputs: Vec::new(),
            dialogs: Vec::new(),
            icons: Vec::new(),
            blur_effects: BTreeMap::new(),
            data: None,
            sources: Vec::new(),
            bars: Vec::new(),
            popups: Vec::new(),
            answered: BTreeMap::new(),
            inhibitors: Vec::new(),
        }
    }

    /// Maps a bar as waybar does: a layer surface on the `top` layer anchored to the top, left and right edges of the first
    /// output, `height` pixels tall, that reserves an exclusive zone of `height`. Layer shell is advertised on the session
    /// socket only, so the client must have connected there. The bar lives as long as the client.
    pub fn map_bar(&mut self, namespace: &str, height: u32) {
        self.map_layer(
            namespace,
            zwlr_layer_shell_v1::Layer::Top,
            (0, height),
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            i32::try_from(height).expect("a bar height"),
            0,
        );
    }

    /// Maps a bar as [`Mapper::map_bar`] does, placed `margin` pixels down from the top edge and in from the left and right
    /// ones: what Waybar asks for with `margin-top`, `margin-left` and `margin-right`. Its zone is its height, as Waybar sets
    /// it, so the strip it reserves is the zone and the top margin.
    pub fn map_bar_with_margin(&mut self, namespace: &str, height: u32, margin: i32) {
        self.map_layer(
            namespace,
            zwlr_layer_shell_v1::Layer::Top,
            (0, height),
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            i32::try_from(height).expect("a bar height"),
            margin,
        );
    }

    /// Maps a dock as a Waybar dock is: a layer surface on the `top` layer anchored to the bottom, left and right edges of the
    /// first output, `height` pixels tall, that reserves an exclusive zone of `height` and takes the pointer over its whole width.
    /// Like [`Mapper::map_bar`], it needs the session socket and lives as long as the client.
    pub fn map_dock(&mut self, namespace: &str, height: u32) {
        self.map_layer(
            namespace,
            zwlr_layer_shell_v1::Layer::Top,
            (0, height),
            zwlr_layer_surface_v1::Anchor::Bottom
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            i32::try_from(height).expect("a dock height"),
            0,
        );
    }

    /// Maps a layer surface on the `overlay` layer that covers the whole first output, anchored to its four edges, and is
    /// left alone by other surfaces' zones (exclusive zone -1), as a screen dimmer or an on-screen display does. Its pixels
    /// are transparent, and it takes the pointer over the whole output unless a plugin lets the pointer through. Like
    /// [`Mapper::map_bar`], it needs the session socket and lives as long as the client.
    pub fn map_overlay(&mut self, namespace: &str) {
        self.map_layer(
            namespace,
            zwlr_layer_shell_v1::Layer::Overlay,
            (0, 0),
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Bottom
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            -1,
            0,
        );
    }

    /// Maps a layer surface on the `overlay` layer, `width` by `height` pixels and centred on the first output, with no
    /// exclusive zone: an on-screen display, such as the one that shows a volume change. Like [`Mapper::map_bar`], it needs
    /// the session socket and lives as long as the client.
    pub fn map_osd(&mut self, namespace: &str, width: u32, height: u32) {
        self.map_layer(
            namespace,
            zwlr_layer_shell_v1::Layer::Overlay,
            (width, height),
            zwlr_layer_surface_v1::Anchor::empty(),
            -1,
            0,
        );
    }

    /// Maps a layer surface of `namespace` on `layer`, anchored to `anchor`, `width` pixels wide and `height` pixels tall (0: as
    /// the compositor configures it, which is what a surface anchored to both edges of that side gets), with the exclusive zone
    /// `zone` and `margin` on every edge it is anchored to.
    fn map_layer(
        &mut self,
        namespace: &str,
        layer: zwlr_layer_shell_v1::Layer,
        size: (u32, u32),
        anchor: zwlr_layer_surface_v1::Anchor,
        zone: i32,
        margin: i32,
    ) {
        let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = self
            .globals
            .bind(&self.qh, 1..=4, ())
            .expect("the session socket advertises zwlr_layer_shell_v1");
        let surface = self.compositor.create_surface(&self.qh, ());
        let layer = shell.get_layer_surface(&surface, None, layer, namespace.to_owned(), &self.qh, ());
        let (requested_width, height) = size;
        layer.set_size(requested_width, height);
        layer.set_anchor(anchor);
        layer.set_exclusive_zone(zone);
        layer.set_margin(margin, margin, margin, margin);
        surface.commit();
        self.app.layer_size = None;
        self.roundtrip();
        let (width, configured) = self.app.layer_size.expect("the layer surface was configured");
        let (width, height) = (
            i32::try_from(width).expect("a width"),
            i32::try_from(if height == 0 { configured } else { height }).expect("a height"),
        );
        let buffer = self.buffer(width, height);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
        self.roundtrip();
        self.bars.push((shell, surface, layer));
    }

    /// Makes every window this client maps from now on ask the compositor for server-side decorations before its
    /// first commit, the way a toolkit that wants the plugin's title bar does. Without it the client draws its own
    /// title bar and the plugin gives it none.
    #[must_use]
    pub fn requesting_server_side(mut self) -> Self {
        self.asks = Some(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        self
    }

    /// Makes every window this client maps from now on ask to be fullscreen before its first commit, as a video player or a game
    /// that starts fullscreen does.
    #[must_use]
    pub fn opening_fullscreen(mut self) -> Self {
        self.opens_fullscreen = true;
        self
    }

    /// Fills every buffer this client attaches from now on with `argb` (`0xAARRGGBB`, premultiplied), so what it maps is
    /// seen in a frame: a window, a bar or a display of one flat colour. Without it the buffers are transparent.
    #[must_use]
    pub fn painting(mut self, argb: u32) -> Self {
        self.fill = argb;
        self
    }

    /// Makes every window this client maps from now on ask for client-side decorations before its first commit, the
    /// way foot does: it draws its own frame unless the compositor answers server-side.
    #[must_use]
    pub fn requesting_client_side(mut self) -> Self {
        self.asks = Some(zxdg_toplevel_decoration_v1::Mode::ClientSide);
        self
    }

    /// Makes every window this client maps from now on set the window geometry `(x, y, width, height)` before its first
    /// buffer, the way foot does with its title bar above the main surface (`(0, -26, 700, 500)` for a 700 by 474 buffer).
    #[must_use]
    pub fn with_window_geometry(mut self, geometry: (i32, i32, i32, i32)) -> Self {
        self.geometry = Some(geometry);
        self
    }

    /// Binds the session's first `wl_output`, so that the compositor tells this client which output each of its surfaces
    /// is on (`wl_surface.enter`): a client that has bound no output is told nothing.
    #[must_use]
    pub fn listening_to_outputs(mut self) -> Self {
        let output = self
            .globals
            .bind(&self.qh, 1..=4, ())
            .expect("the session advertises wl_output");
        self.outputs.push(output);
        self.roundtrip();
        self
    }

    /// How many `wl_surface.enter` events window number `window`'s surface has been sent.
    pub fn entered(&self, window: usize) -> u32 {
        let id = self.windows[window].0.id().protocol_id();
        self.app.surface_enters.get(&id).copied().unwrap_or(0)
    }

    /// Makes window number `window` a dialog (`xdg_wm_dialog_v1.get_xdg_dialog`), as GTK 4 does for every window it
    /// opens. The dialog object lives until the client goes.
    pub fn dialog(&mut self, window: usize) {
        let manager: xdg_wm_dialog_v1::XdgWmDialogV1 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("the session advertises xdg_wm_dialog_v1");
        let dialog = manager.get_xdg_dialog(&self.windows[window].2, &self.qh, ());
        self.dialogs.push(dialog);
        self.roundtrip();
    }

    /// Makes window number `window` a modal dialog: [`Mapper::dialog`], then `xdg_dialog_v1.set_modal`, committed, as GTK 4 does
    /// for a window with a parent that blocks it.
    pub fn modal(&mut self, window: usize) {
        self.dialog(window);
        self.dialogs.last().expect("the dialog object").set_modal();
        self.windows[window].0.commit();
        self.roundtrip();
    }

    /// Asks for a blur behind the rectangles `rects` (`x`, `y`, `width`, `height` in surface coordinates) of window number
    /// `window` with `ext-background-effect-v1`, and commits its surface; no rectangle unsets the region. The effect object is
    /// made at the first call and kept until the client goes.
    pub fn blur_region(&mut self, window: usize, rects: &[(i32, i32, i32, i32)]) {
        if !self.blur_effects.contains_key(&window) {
            let manager: ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1 = self
                .globals
                .bind(&self.qh, 1..=1, ())
                .expect("the session advertises ext_background_effect_manager_v1");
            let effect = manager.get_background_effect(&self.windows[window].0, &self.qh, ());
            self.blur_effects.insert(window, effect);
        }
        let effect = &self.blur_effects[&window];
        if rects.is_empty() {
            effect.set_blur_region(None);
        } else {
            let region = self.compositor.create_region(&self.qh, ());
            for &(x, y, width, height) in rects {
                region.add(x, y, width, height);
            }
            effect.set_blur_region(Some(&region));
            region.destroy();
        }
        self.windows[window].0.commit();
        self.roundtrip();
    }

    /// Sets the input region of window number `window` to the rectangles `rects` (`x`, `y`, `width`, `height` in surface
    /// coordinates, `wl_surface.set_input_region`) and commits its surface, as a toolkit does that takes the pointer over a
    /// resize border outside its window geometry and not over the rest of its shadow.
    pub fn input_region(&mut self, window: usize, rects: &[(i32, i32, i32, i32)]) {
        let region = self.compositor.create_region(&self.qh, ());
        for &(x, y, width, height) in rects {
            region.add(x, y, width, height);
        }
        let surface = &self.windows[window].0;
        surface.set_input_region(Some(&region));
        region.destroy();
        surface.commit();
        self.roundtrip();
    }

    /// The protocol id of window number `window`'s surface, which [`PointerLog::surface`] names while the pointer is over it.
    pub fn window_surface(&self, window: usize) -> u32 {
        self.windows[window].0.id().protocol_id()
    }

    /// Gives window number `window` a 48 by 48 icon of pixels (`xdg_toplevel_icon_v1`, one buffer of a pool of its own),
    /// as GTK 4 does for every window, and returns the pool's file as (device, inode). The icon object lives until the
    /// client goes; the compositor holds the pool for as long as the window's state names the icon.
    pub fn icon(&mut self, window: usize) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt as _;
        let manager: xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("the session advertises xdg_toplevel_icon_manager_v1");
        let (side, stride) = (48, 48 * 4);
        let file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(u64::try_from(stride * side).expect("a length"))
            .expect("a pool that big");
        let meta = file.metadata().expect("the pool file's metadata");
        let pool = self.shm.create_pool(file.as_fd(), stride * side, &self.qh, ());
        let buffer = pool.create_buffer(0, side, side, stride, wl_shm::Format::Argb8888, &self.qh, ());
        let icon = manager.create_icon(&self.qh, ());
        icon.add_buffer(&buffer, 1);
        let (surface, _, toplevel) = &self.windows[window];
        manager.set_icon(toplevel, Some(&icon));
        surface.commit();
        self.icons.push(icon);
        self.roundtrip();
        (meta.dev(), meta.ino())
    }

    /// The modes the compositor told window number `window`'s decoration object, in order: empty for a window that was
    /// mapped without one.
    pub fn decoration_modes(&self, window: usize) -> Vec<zxdg_toplevel_decoration_v1::Mode> {
        self.decorations[window]
            .as_ref()
            .and_then(|decoration| self.app.decorations.get(&decoration.id().protocol_id()))
            .cloned()
            .unwrap_or_default()
    }

    /// Processes every event the session has sent, which answers its pings.
    pub fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.app).expect("a round trip");
    }

    /// Draws window number `window` again (a new buffer, all of it damaged) with a frame callback, as an animating application draws
    /// each frame, and waits up to `patience` for the compositor to call it back. True when it did: the compositor composed a frame
    /// with the window in it.
    pub fn frame(&mut self, window: usize, patience: Duration) -> bool {
        let before = self.app.frames;
        let buffer = self.buffer(200, 150);
        let surface = &self.windows[window].0;
        surface.frame(&self.qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, 200, 150);
        surface.commit();
        let deadline = std::time::Instant::now() + patience;
        while self.app.frames == before {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            self.roundtrip();
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// A picture of `width` by `height` that the client keeps between frames, with the file behind it that [`Mapper::redraw`]
    /// writes: an application that redraws a part of its window draws into the buffer it has, and does not make a new one.
    pub fn canvas(&self, width: i32, height: i32) -> Canvas {
        let stride = width * 4;
        let length = stride * height;
        let file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(u64::try_from(length).expect("a length"))
            .expect("a buffer that big");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &self.qh, ());
        pool.destroy();
        Canvas {
            file,
            buffer,
            width,
            height,
        }
    }

    /// Paints `rect` (x, y, width, height) of `canvas` in `shade`, attaches the canvas to window number `window` and commits with
    /// only that rectangle damaged, as an application that redraws a small part of its window does. Waits for the compositor to
    /// read the commit.
    pub fn redraw(&mut self, window: usize, canvas: &Canvas, rect: (i32, i32, i32, i32), shade: u8) {
        use std::os::unix::fs::FileExt as _;
        let (x, y, width, height) = rect;
        assert!(
            x >= 0 && y >= 0 && x + width <= canvas.width && y + height <= canvas.height,
            "the rectangle {rect:?} lies in the {}x{} canvas",
            canvas.width,
            canvas.height
        );
        let row: Vec<u8> = [shade, 0x40, 0x20, 0xff]
            .into_iter()
            .cycle()
            .take(usize::try_from(width * 4).expect("a width"))
            .collect();
        for line in y..y + height {
            let at = u64::try_from((line * canvas.width + x) * 4).expect("an offset");
            canvas.file.write_all_at(&row, at).expect("a row of pixels");
        }
        let surface = &self.windows[window].0;
        surface.attach(Some(&canvas.buffer), 0, 0);
        // The compositor is bound at version 1, which has no `damage_buffer`: at scale 1 the two are the same rectangle.
        surface.damage(x, y, width, height);
        surface.commit();
        self.roundtrip();
    }

    /// Closes every window the compositor asked to close (`xdg_toplevel.close`), as an application that has nothing to save does, and
    /// returns how many it closed.
    pub fn answer_close_requests(&mut self) -> usize {
        self.roundtrip();
        let mut closed = 0;
        while let Some(at) = self
            .windows
            .iter()
            .position(|(_, _, toplevel)| self.app.close_requests.contains(&toplevel.id().protocol_id()))
        {
            self.close_window(at);
            closed += 1;
        }
        closed
    }

    /// Creates a toplevel and maps it with a buffer of 200 by 150.
    pub fn map_window(&mut self, app_id: &str, title: &str) {
        self.map_window_sized(app_id, title, 200, 150);
    }

    /// Sets the title of window number `window` (in the order they were mapped), commits the window's surface and waits for the
    /// round trip. The compositor reads a toplevel's title at its commit, as an application commits its next frame after a new
    /// title. A title is a change the compositor publishes to every subscriber of the tree, so a client that sets a long one
    /// over and over is the cheapest way to make the compositor talk.
    pub fn set_title(&mut self, window: usize, title: &str) {
        let (surface, _, toplevel) = &self.windows[window];
        toplevel.set_title(title.to_owned());
        surface.commit();
        self.roundtrip();
    }

    /// Creates a toplevel and maps it with a buffer of `width` by `height`.
    pub fn map_window_sized(&mut self, app_id: &str, title: &str, width: i32, height: i32) {
        self.map_toplevel(app_id, title, width, height, None, Duration::ZERO);
    }

    /// [`Mapper::map_window_sized`], with the first buffer drawn `still` after the initial configure, as an application that takes
    /// a while to draw its first frame does. Nothing reaches the session meanwhile.
    pub fn map_window_drawn_late(&mut self, app_id: &str, title: &str, width: i32, height: i32, still: Duration) {
        self.map_toplevel(app_id, title, width, height, None, still);
    }

    /// Creates a toplevel that is a dialog of window number `parent` (`xdg_toplevel.set_parent` before its first commit) and maps it
    /// with a buffer of `width` by `height`.
    pub fn map_dialog(&mut self, app_id: &str, title: &str, width: i32, height: i32, parent: usize) {
        self.map_toplevel(app_id, title, width, height, Some(parent), Duration::ZERO);
    }

    /// [`Mapper::map_window_sized`], with the toplevel a dialog of window number `parent` when there is one, and its first buffer
    /// drawn `still` after the initial configure.
    fn map_toplevel(
        &mut self,
        app_id: &str,
        title: &str,
        width: i32,
        height: i32,
        parent: Option<usize>,
        still: Duration,
    ) {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg.get_toplevel(&self.qh, ());
        if let Some(parent) = parent {
            toplevel.set_parent(Some(&self.windows[parent].2));
        }
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        let decoration = self.asks.map(|mode| {
            let manager: zxdg_decoration_manager_v1::ZxdgDecorationManagerV1 = self
                .globals
                .bind(&self.qh, 1..=1, ())
                .expect("the session advertises zxdg_decoration_manager_v1");
            let decoration = manager.get_toplevel_decoration(&toplevel, &self.qh, ());
            decoration.set_mode(mode);
            decoration
        });
        if self.opens_fullscreen {
            toplevel.set_fullscreen(None);
        }
        surface.commit();
        self.roundtrip();
        let id = toplevel.id().protocol_id();
        let before = self.app.configure_log.get(&id).map_or(0, Vec::len);
        self.app.configures_before_buffer.insert(id, before);
        std::thread::sleep(still);
        let buffer = self.buffer(width, height);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        if let Some((x, y, geometry_width, geometry_height)) = self.geometry {
            xdg.set_window_geometry(x, y, geometry_width, geometry_height);
            self.margin = (width - geometry_width, height - geometry_height);
        }
        surface.commit();
        self.roundtrip();
        self.windows.push((surface, xdg, toplevel));
        self.decorations.push(decoration);
    }

    /// Creates a toplevel and commits it once with no buffer, as a client does before it has drawn anything, and never
    /// attaches one: a window the compositor knows of that has no content and does not map.
    pub fn open_window_without_buffer(&mut self, app_id: &str, title: &str) {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        surface.commit();
        self.roundtrip();
        self.windows.push((surface, xdg, toplevel));
        self.decorations.push(None);
    }

    /// Creates a toplevel and never commits it, as a client does that stops between `get_toplevel` and its first commit:
    /// the compositor holds a toplevel with no committed state at all.
    pub fn open_window_without_commit(&mut self, app_id: &str, title: &str) {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        self.roundtrip();
        self.windows.push((surface, xdg, toplevel));
        self.decorations.push(None);
    }

    /// Closes window number `window`, as an application does: its protocol objects are destroyed. The windows mapped
    /// after it move down by one number.
    pub fn close_window(&mut self, window: usize) {
        let (surface, xdg, toplevel) = self.windows.remove(window);
        if let Some(decoration) = self.decorations.remove(window) {
            decoration.destroy();
        }
        toplevel.destroy();
        xdg.destroy();
        surface.destroy();
        self.roundtrip();
    }

    /// Unmaps window number `window` as a client hides a window it keeps: it commits no buffer. The toplevel stays, to be
    /// mapped again with [`Mapper::remap_window`].
    pub fn unmap_window(&mut self, window: usize) {
        let surface = &self.windows[window].0;
        surface.attach(None, 0, 0);
        surface.commit();
        self.roundtrip();
    }

    /// Maps window number `window` again after [`Mapper::unmap_window`], as xdg-shell has a client do: the unmap reset the
    /// toplevel's state, so it sets its app id and title again and commits with no buffer, which the compositor answers with
    /// a new initial configure, then, once that is acknowledged, a buffer of `width` by `height` with the window geometry
    /// the client's windows set.
    pub fn remap_window(&mut self, window: usize, app_id: &str, title: &str, width: i32, height: i32) {
        self.remap_toplevel(window, app_id, title, width, height, None);
    }

    /// [`Mapper::remap_window`] for a dialog of window number `parent`, which names its parent again before it maps.
    pub fn remap_dialog(&mut self, window: usize, app_id: &str, title: &str, width: i32, height: i32, parent: usize) {
        self.remap_toplevel(window, app_id, title, width, height, Some(parent));
    }

    /// The body of [`Mapper::remap_window`] and [`Mapper::remap_dialog`].
    fn remap_toplevel(
        &mut self,
        window: usize,
        app_id: &str,
        title: &str,
        width: i32,
        height: i32,
        parent: Option<usize>,
    ) {
        let (surface, _, toplevel) = &self.windows[window];
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        if let Some(parent) = parent {
            toplevel.set_parent(Some(&self.windows[parent].2));
        }
        surface.commit();
        self.roundtrip();
        let buffer = self.buffer(width, height);
        let (surface, xdg, _) = &self.windows[window];
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        if let Some((x, y, geometry_width, geometry_height)) = self.geometry {
            xdg.set_window_geometry(x, y, geometry_width, geometry_height);
        }
        surface.commit();
        self.roundtrip();
    }

    /// Maps a popup of window number `window` with a buffer of `size`, as a menu is opened: its top left corner is
    /// `offset` from the top left corner of the window geometry, `adjustment` says how the compositor may move it to keep it
    /// on the output, and a `reactive` popup asks to be placed again when its window moves (`xdg_positioner.set_reactive`).
    /// Returns the popup's number.
    pub fn map_popup(
        &mut self,
        window: usize,
        size: (i32, i32),
        offset: (i32, i32),
        adjustment: xdg_positioner::ConstraintAdjustment,
        reactive: bool,
    ) -> usize {
        let positioner = self.wm_base.create_positioner(&self.qh, ());
        positioner.set_size(size.0, size.1);
        positioner.set_anchor_rect(0, 0, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        positioner.set_offset(offset.0, offset.1);
        positioner.set_constraint_adjustment(adjustment);
        if reactive {
            positioner.set_reactive();
        }
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let popup = xdg.get_popup(Some(&self.windows[window].1), &positioner, &self.qh, ());
        positioner.destroy();
        surface.commit();
        self.roundtrip();
        let buffer = self.buffer(size.0, size.1);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, size.0, size.1);
        surface.commit();
        self.roundtrip();
        self.popups.push((surface, xdg, popup));
        self.popups.len() - 1
    }

    /// Every place popup number `popup` was configured at (`xdg_popup.configure`: `x`, `y`, `width`, `height` from its
    /// parent's window geometry), oldest first.
    pub fn popup_configures(&self, popup: usize) -> &[(i32, i32, i32, i32)] {
        let id = self.popups[popup].2.id().protocol_id();
        self.app.popup_configures.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The protocol id of popup number `popup`'s surface, as [`PointerLog::surface`] names it.
    pub fn popup_surface(&self, popup: usize) -> u32 {
        self.popups[popup].0.id().protocol_id()
    }

    /// Answers the last configure of window number `window` the way a client that draws outside its window geometry
    /// does: its window geometry becomes the size it was configured to, at the origin it set, redrawn as
    /// [`Self::commit_geometry`] does. Returns the window geometry it committed, or `None` while the window has had no
    /// configure that names a size.
    pub fn redraw_to_configure(&mut self, window: usize) -> Option<(i32, i32, i32, i32)> {
        let (width, height) = self
            .configured(window)
            .filter(|&(width, height)| width > 0 && height > 0)?;
        let (x, y, _, _) = self.geometry?;
        self.commit_geometry(window, (x, y, width, height));
        Some((x, y, width, height))
    }

    /// Commits a new window geometry `(x, y, width, height)` for window number `window`, with a buffer of that size
    /// plus what the client draws around its window (the margin the first buffer had over the first geometry).
    pub fn commit_geometry(&mut self, window: usize, geometry: (i32, i32, i32, i32)) {
        let (x, y, width, height) = geometry;
        let (buffer_width, buffer_height) = (width + self.margin.0, height + self.margin.1);
        let buffer = self.buffer(buffer_width, buffer_height);
        let (surface, xdg, _) = &self.windows[window];
        xdg.set_window_geometry(x, y, width, height);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, buffer_width, buffer_height);
        surface.commit();
        self.roundtrip();
    }

    /// Answers the configures window number `window` was sent since the last call the way a terminal does, and returns the window
    /// geometry it committed, or `None` when there was nothing new to answer. A terminal draws whole character cells of `cell`: it
    /// commits the largest size in whole cells that fits the configure, except when the configure says the window is maximised,
    /// fullscreen or tiled on any edge, where it fills the size exactly and pads the cells. A configure that names no size is answered
    /// with the size the window has.
    pub fn answer_in_cells(&mut self, window: usize, cell: (i32, i32)) -> Option<(i32, i32)> {
        self.roundtrip();
        let sent = self.configure_log(window).len();
        if self.answered.get(&window).copied().unwrap_or(0) >= sent {
            return None;
        }
        self.answered.insert(window, sent);
        let (width, height, states) = self.configure_log(window).last().cloned()?;
        if width <= 0 || height <= 0 {
            return None;
        }
        // MAXIMIZED is 1, FULLSCREEN 2 and the four TILED edges 5 to 8 (`xdg_toplevel.state`).
        let fills = states.iter().any(|state| matches!(state, 1 | 2 | 5..=8));
        let drawn = if fills {
            (width, height)
        } else {
            ((width / cell.0).max(1) * cell.0, (height / cell.1).max(1) * cell.1)
        };
        let (x, y) = self.geometry.map_or((0, 0), |(x, y, _, _)| (x, y));
        self.commit_geometry(window, (x, y, drawn.0, drawn.1));
        Some(drawn)
    }

    /// Asks the compositor to make window number `window` (in the order they were mapped) fullscreen.
    pub fn fullscreen(&mut self, window: usize) {
        self.windows[window].2.set_fullscreen(None);
        self.roundtrip();
    }

    /// Asks the compositor to take window number `window` out of fullscreen.
    pub fn unfullscreen(&mut self, window: usize) {
        self.windows[window].2.unset_fullscreen();
        self.roundtrip();
    }

    /// Asks the compositor to minimise window number `window`.
    pub fn minimize(&mut self, window: usize) {
        self.windows[window].2.set_minimized();
        self.roundtrip();
    }

    /// Asks the compositor to maximise window number `window`, as a toolkit's maximise button does.
    pub fn maximize(&mut self, window: usize) {
        self.windows[window].2.set_maximized();
        self.windows[window].0.commit();
        self.roundtrip();
    }

    /// Asks the compositor to take window number `window` out of maximise.
    pub fn unmaximize(&mut self, window: usize) {
        self.windows[window].2.unset_maximized();
        self.windows[window].0.commit();
        self.roundtrip();
    }

    /// The states of window number `window`'s last configure (`STATE_FULLSCREEN` is one), or none before the first.
    pub fn states(&self, window: usize) -> Vec<u32> {
        let id = self.windows[window].2.id().protocol_id();
        self.app
            .configures
            .get(&id)
            .map_or_else(Vec::new, |(_, _, states)| states.clone())
    }

    /// The size of window number `window`'s last configure.
    pub fn configured(&self, window: usize) -> Option<(i32, i32)> {
        let id = self.windows[window].2.id().protocol_id();
        self.app.configures.get(&id).map(|(width, height, _)| (*width, *height))
    }

    /// The bounds of window number `window`'s last `configure_bounds`, or none when it has had none.
    pub fn bounds(&self, window: usize) -> Option<(i32, i32)> {
        let id = self.windows[window].2.id().protocol_id();
        self.app.bounds.get(&id).copied()
    }

    /// Every configure window number `window` has received, oldest first, as `(width, height, states)`.
    pub fn configure_log(&self, window: usize) -> &[(i32, i32, Vec<u32>)] {
        let id = self.windows[window].2.id().protocol_id();
        self.app.configure_log.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The configures window number `window` has received since it attached its first buffer, oldest first, as `(width, height,
    /// states)`.
    pub fn configures_since_buffer(&self, window: usize) -> &[(i32, i32, Vec<u32>)] {
        let id = self.windows[window].2.id().protocol_id();
        let before = self.app.configures_before_buffer.get(&id).copied().unwrap_or(0);
        self.configure_log(window).get(before..).unwrap_or(&[])
    }

    /// Maps a toplevel the way a toolkit does: its size limits first, then a buffer of `own` with the window geometry set
    /// to it. Returns the window's number.
    pub fn map_toolkit_window(&mut self, app_id: &str, title: &str, own: (i32, i32)) -> usize {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let toplevel = xdg.get_toplevel(&self.qh, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(title.to_owned());
        toplevel.set_min_size(139, 126);
        toplevel.set_max_size(0, 0);
        surface.commit();
        self.roundtrip();
        self.windows.push((surface, xdg, toplevel));
        self.decorations.push(None);
        let window = self.windows.len() - 1;
        self.draw_configured(window, own);
        window
    }

    /// Draws window number `window` the way a toolkit answers a configure: a buffer at the size it was told, with the
    /// window geometry set to that size. `own` is the size it draws at when the compositor named none.
    pub fn draw_configured(&mut self, window: usize, own: (i32, i32)) {
        self.roundtrip();
        let (width, height) = self
            .configured(window)
            .filter(|&(width, height)| width > 0 && height > 0)
            .unwrap_or(own);
        let buffer = self.buffer(width, height);
        let (surface, xdg, _) = &self.windows[window];
        xdg.set_window_geometry(0, 0, width, height);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
        self.roundtrip();
    }

    /// A shared-memory buffer of `width` by `height`.
    fn buffer(&self, width: i32, height: i32) -> wl_buffer::WlBuffer {
        use std::os::unix::fs::FileExt as _;
        let stride = width * 4;
        let length = stride * height;
        let bytes = usize::try_from(length).expect("a length");
        let file = tempfile::tempfile().expect("a shared memory file");
        file.set_len(u64::try_from(length).expect("a length"))
            .expect("a buffer that big");
        if self.fill != 0 {
            let pixels: Vec<u8> = self.fill.to_le_bytes().into_iter().cycle().take(bytes).collect();
            file.write_all_at(&pixels, 0).expect("the pixels");
        }
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &self.qh, ())
    }

    /// Binds the seat's pointer, so the client is told the serial of a button press and the events that [`pointer`]
    /// reports. A press the compositor sends this client afterwards is what `press_serial` reports. Listening twice is
    /// listening once.
    ///
    /// [`pointer`]: Self::pointer
    pub fn listen_pointer(&mut self) {
        if self.seat.is_some() {
            return;
        }
        let seat: wl_seat::WlSeat = self
            .globals
            .bind(&self.qh, 1..=5, ())
            .expect("the session advertises wl_seat");
        self.seat = Some(seat);
        self.roundtrip();
        self.roundtrip();
    }

    /// What the client's pointer has been told, which stays current as the client is dispatched. The client listens to
    /// the pointer from the first call.
    pub fn pointer(&mut self) -> PointerLog {
        self.listen_pointer();
        self.app.log.clone()
    }

    /// What the client's keyboard has been told, which stays current as the client is dispatched. The client listens to
    /// the keyboard from the first call, and has the keys from then on.
    pub fn keyboard(&mut self) -> KeyLog {
        self.listen_pointer();
        self.app.keys.clone()
    }

    /// Names `shape` as the pointer's cursor (`wp_cursor_shape_v1`) each time the pointer enters one of the client's
    /// surfaces, as GTK 4 does. The client listens to the pointer from the first call.
    pub fn show_shape(&mut self, shape: wp_cursor_shape_device_v1::Shape) {
        self.listen_pointer();
        let manager: wp_cursor_shape_manager_v1::WpCursorShapeManagerV1 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("the session advertises wp_cursor_shape_manager_v1");
        let pointer = self.app.pointer.clone().expect("the seat has a pointer");
        self.app.shape = Some((manager.get_pointer(&pointer, &self.qh, ()), shape));
        self.roundtrip();
    }

    /// Names `shape` as the pointer's cursor now, with the serial of the last enter, as a toolkit does when the widget
    /// under the pointer changes. [`Mapper::show_shape`] ran first.
    pub fn name_shape(&mut self, shape: wp_cursor_shape_device_v1::Shape) {
        let (device, _) = self.app.shape.as_ref().expect("show_shape ran first");
        device.set_shape(self.app.enter_serial, shape);
        self.roundtrip();
    }

    /// The serial of the last button press the compositor sent this client, if it has sent one.
    pub fn press_serial(&self) -> Option<u32> {
        (self.app.serial != 0).then_some(self.app.serial)
    }

    /// Takes part in drag and drop: listens to the pointer and makes the seat's data device. A drag that comes over the
    /// client's surfaces is accepted as `text/plain`, copied.
    pub fn join_drag_and_drop(&mut self) {
        self.listen_pointer();
        let manager: wl_data_device_manager::WlDataDeviceManager = self
            .globals
            .bind(&self.qh, 3..=3, ())
            .expect("the session advertises wl_data_device_manager 3");
        let seat = self.seat.clone().expect("listen_pointer bound the seat");
        let device = manager.get_data_device(&seat, &self.qh, ());
        self.data = Some((manager, device));
        self.roundtrip();
    }

    /// Starts a drag of `text/plain` from window number `window` with the serial of the last button press the client was
    /// sent (`wl_data_device.start_drag`, no icon), as a toolkit does when its user drags a selection.
    pub fn start_drag(&mut self, window: usize) {
        let serial = self.press_serial().expect("the client was sent a button press");
        let (manager, device) = self.data.as_ref().expect("join_drag_and_drop ran first");
        let source = manager.create_data_source(&self.qh, ());
        source.offer("text/plain".to_owned());
        source.set_actions(wl_data_device_manager::DndAction::Copy);
        device.start_drag(Some(&source), &self.windows[window].0, None, serial);
        self.sources.push(source);
        self.roundtrip();
    }

    /// Asks to move window number `window` with the serial of the last button press the client was sent
    /// (`xdg_toplevel.move`), as GTK 4 does with the press it starts a text drag with.
    pub fn request_move(&mut self, window: usize) {
        let seat = self.seat.clone().expect("listen_pointer ran first");
        let serial = self.press_serial().expect("the client was sent a button press");
        self.windows[window].2._move(&seat, serial);
        self.roundtrip();
    }

    /// Asks to resize window number `window` by `edge` with the serial of the last button press the client was sent
    /// (`xdg_toplevel.resize`), as a toolkit does when its user presses on the window's own border.
    pub fn request_resize(&mut self, window: usize, edge: xdg_toplevel::ResizeEdge) {
        let seat = self.seat.clone().expect("listen_pointer ran first");
        let serial = self.press_serial().expect("the client was sent a button press");
        self.windows[window].2.resize(&seat, serial, edge);
        self.roundtrip();
    }

    /// Asks the compositor to pass the session's shortcuts to window number `window` while it has the keyboard
    /// (`zwp_keyboard_shortcuts_inhibitor_v1`), as a remote desktop or a virtual machine's viewer does when it grabs the keyboard,
    /// and waits until the compositor grants it (`active`). The inhibitor lives until the client goes.
    pub fn inhibit_shortcuts(&mut self, window: usize) {
        self.listen_pointer();
        let manager: zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("the session advertises zwp_keyboard_shortcuts_inhibit_manager_v1");
        let seat = self.seat.clone().expect("listen_pointer bound the seat");
        let inhibitor = manager.inhibit_shortcuts(&self.windows[window].0, &seat, &self.qh, ());
        self.inhibitors.push(inhibitor);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !self.app.inhibiting {
            assert!(
                std::time::Instant::now() < deadline,
                "the compositor never granted the shortcuts inhibitor"
            );
            self.roundtrip();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What the client's drag and drop has been told so far, after dispatching what the session sent.
    pub fn drag(&mut self) -> DragLog {
        self.roundtrip();
        self.app.drag.clone()
    }

    /// Asks for the window menu the way a client does when its user right-clicks its own titlebar: `xdg_toplevel.show_window_menu` for
    /// window number `window` at (`x`, `y`) in its surface, with the serial of the last button press the client was sent.
    pub fn show_window_menu(&mut self, window: usize, x: i32, y: i32) {
        let seat = self.seat.clone().expect("listen_pointer ran first");
        let serial = self
            .press_serial()
            .expect("the client was sent a button press, so it holds a serial");
        self.windows[window].2.show_window_menu(&seat, serial, x, y);
        self.roundtrip();
    }

    /// Asks for an activation token with `serial` (a button press the client was sent) and redeems it for window
    /// number `window`: the request a client makes to be brought forward. The compositor decides whether to allow it.
    pub fn activate(&mut self, window: usize, serial: u32) {
        let seat = self.seat.clone().expect("listen_pointer ran first");
        let activation: xdg_activation_v1::XdgActivationV1 = self
            .globals
            .bind(&self.qh, 1..=1, ())
            .expect("the session advertises xdg_activation_v1");
        self.app.token = None;
        let token = activation.get_activation_token(&self.qh, ());
        token.set_serial(serial, &seat);
        token.commit();
        for _ in 0..40 {
            self.roundtrip();
            if self.app.token.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let token = self
            .app
            .token
            .clone()
            .expect("the compositor minted a token for the click");
        activation.activate(token, &self.windows[window].0);
        self.roundtrip();
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, ()> for App {
            fn event(_: &mut Self, _: &$proxy, _: <$proxy as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    wl_compositor::WlCompositor,
    wl_output::WlOutput,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer::WlDataOffer,
    xdg_activation_v1::XdgActivationV1,
    xdg_dialog_v1::XdgDialogV1,
    xdg_wm_dialog_v1::XdgWmDialogV1,
    xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
    xdg_toplevel_icon_v1::XdgToplevelIconV1,
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    wl_region::WlRegion,
    ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    xdg_positioner::XdgPositioner,
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
);

impl Dispatch<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => app.inhibiting = true,
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => app.inhibiting = false,
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            app.frames += 1;
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        app: &mut Self,
        surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, width, height } = event {
            surface.ack_configure(serial);
            app.layer_size = Some((width, height));
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter { serial, id, .. } => {
                app.drag.entered += 1;
                // The drag is accepted as text, copied, as a text field accepts dropped text.
                if let Some(offer) = id {
                    offer.accept(serial, Some("text/plain".to_owned()));
                    offer.set_actions(
                        wl_data_device_manager::DndAction::Copy,
                        wl_data_device_manager::DndAction::Copy,
                    );
                }
            }
            wl_data_device::Event::Leave => app.drag.left += 1,
            wl_data_device::Event::Drop => app.drag.dropped += 1,
            _ => {}
        }
    }

    wayland_client::event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::DndDropPerformed => app.drag.drop_performed += 1,
            wl_data_source::Event::Cancelled => app.drag.cancelled += 1,
            // The bytes a target asks for: the pipe is closed, an empty text.
            wl_data_source::Event::Send { fd, .. } => drop(fd),
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        app: &mut Self,
        surface: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::Enter { .. } = event {
            *app.surface_enters.entry(surface.id().protocol_id()).or_default() += 1;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        toplevel: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                let states: Vec<u32> = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|state| u32::from_ne_bytes(*state))
                    .collect();
                let id = toplevel.id().protocol_id();
                app.configure_log
                    .entry(id)
                    .or_default()
                    .push((width, height, states.clone()));
                app.configures.insert(id, (width, height, states));
            }
            xdg_toplevel::Event::ConfigureBounds { width, height } => {
                app.bounds.insert(toplevel.id().protocol_id(), (width, height));
            }
            xdg_toplevel::Event::Close => app.close_requests.push(toplevel.id().protocol_id()),
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for App {
    fn event(
        app: &mut Self,
        popup: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_popup::Event::Configure { x, y, width, height } = event {
            app.popup_configures
                .entry(popup.id().protocol_id())
                .or_default()
                .push((x, y, width, height));
        }
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, ()> for App {
    fn event(
        app: &mut Self,
        decoration: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure {
            mode: WEnum::Value(mode),
        } = event
        {
            app.decorations
                .entry(decoration.id().protocol_id())
                .or_default()
                .push(mode);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        app: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Pointer) && app.pointer.is_none() {
                app.pointer = Some(seat.get_pointer(qh, ()));
            }
            if capabilities.contains(wl_seat::Capability::Keyboard) && app.keyboard.is_none() {
                app.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { .. } => {
                app.keys.entered.fetch_add(1, Ordering::SeqCst);
                app.keys.holding.store(true, Ordering::SeqCst);
            }
            wl_keyboard::Event::Leave { .. } => app.keys.holding.store(false, Ordering::SeqCst),
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => app.keys.pressed.lock().expect("the key log").push(key),
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let seen = match event {
            wl_pointer::Event::Enter { surface, serial, .. } => {
                app.enter_serial = serial;
                if let Some((device, shape)) = &app.shape {
                    device.set_shape(serial, *shape);
                }
                app.log.over.store(true, Ordering::SeqCst);
                app.log.surface.store(surface.id().protocol_id(), Ordering::SeqCst);
                PointerEvent::Enter
            }
            wl_pointer::Event::Leave { .. } => {
                app.log.over.store(false, Ordering::SeqCst);
                app.log.surface.store(0, Ordering::SeqCst);
                PointerEvent::Leave
            }
            wl_pointer::Event::Motion { .. } => PointerEvent::Motion,
            wl_pointer::Event::Button {
                serial,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                app.serial = serial;
                app.log.presses.fetch_add(1, Ordering::SeqCst);
                PointerEvent::Press
            }
            wl_pointer::Event::Button { .. } => PointerEvent::Release,
            _ => return,
        };
        app.log.events.lock().expect("the pointer log").push(seen);
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            app.token = Some(token);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        _: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
        }
    }
}

/// Every node of the tree as text, for a failure message.
pub fn dump(ipc: &Path) -> String {
    snapshot(ipc)
        .iter()
        .filter(|node| node.class == "window" || node.class == "screen")
        .map(|node| format!("{node:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}
