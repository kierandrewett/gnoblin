//! The tree's frame boundary: queued transactions are applied at the start of a frame,
//! whole or not at all, in arrival order, and each frame that changes the tree publishes
//! one batch (two when a read waits, see below).
//!
//! The frame path owns the order. [`TreeFrame::drain`] runs first, against the scene the
//! composer draws from. It takes the queue as it stands at the start of the drain: reads
//! see the last published serial, then transactions apply until the frame's budget is
//! spent. Anything that arrives after that snapshot waits for the next frame, so it is
//! never half-drawn. A transaction the budget defers is kept, whole, and is
//! applied first in the next frame.
//!
//! A read sees the scene exactly as the published batches left it. The compositor's own
//! changes are in the scene before the frame announces them, so a frame in which a read
//! waits publishes them first, in a batch of their own, and the read sees that batch's
//! serial. A snapshot an attach takes therefore holds nothing that a later batch
//! announces again.
//!
//! The sending side is [`TreeQueue`]: it is `Send` and cloneable, so the socket that
//! carries the plugin's transactions can hold it on its own thread. The frame never waits
//! on it; the lock is held only to move queued work out or back.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use gnoblin_input::GestureDelivery;
use gnoblin_render::transaction::{
    ClassInfo, Code, Motion, PluginTrackEnd, PropertyInfo, SeatInput, TreeApplied, TreeCall, TreeChange, TreeOp,
    TreeRefusal, TreeTransaction, TreeValue, validate_and_apply,
};
use gnoblin_render::tree_revision::{TreeRevisions, schema_readonly};
use gnoblin_render::{Actor, Scene};
use gnoblin_types::{Keysym, NodeId};
use smithay::input::keyboard::xkb;

/// How long one frame may spend applying tree transactions. A transaction that starts
/// after the budget is spent waits for the next frame; the first transaction of a frame
/// always runs, so a transaction longer than the budget still lands.
pub const TREE_FRAME_BUDGET: Duration = Duration::from_millis(4);

/// What a transaction's reply receives: the serial after the frame it was answered in,
/// and what it changed or why it was refused.
type Reply = Box<dyn FnOnce(u64, Result<TreeApplied, TreeRefusal>) + Send>;

/// Whether the submitter may still change the tree, asked when its transaction applies.
type Admission = Box<dyn Fn() -> bool + Send>;

/// A read that runs at the start of a frame, before its transactions.
type Read = Box<dyn FnOnce(&mut Scene, u64) + Send>;

/// The ids a reaping frame must leave alone, asked when the frame reaps.
type Keep = Box<dyn FnOnce() -> BTreeSet<NodeId> + Send>;

struct Submission {
    /// The serial the plugin built the transaction against.
    base: u64,
    transaction: TreeTransaction,
    /// Asked when the transaction applies, not when it was queued: a holder that detached in
    /// between has lost the right to change the tree, and its queued work must not land.
    admitted: Admission,
    reply: Reply,
}

#[derive(Default)]
struct TreeQueued {
    reads: Vec<Read>,
    /// Detached plugins whose nodes the next frame destroys.
    reaps: Vec<Keep>,
    submissions: VecDeque<Submission>,
}

/// The changes of one frame that changed the tree, for the plugin's mirror.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeBatch {
    /// The serial after the frame.
    pub serial: u64,
    /// Every applied change, in the order the frame applied them.
    pub changes: Vec<TreeChange>,
    /// Method calls, for the compositor to run.
    pub calls: Vec<TreeCall>,
    /// Events the frame delivers to the plugin, in the order they arrived.
    pub events: Vec<FrameTreeEvent>,
    /// Answers to `authenticate` calls the compositor settled, in the order they settled.
    pub answers: Vec<TreeAnswer>,
    /// Timed `set`s of the plugin that ended since the last batch, in the order they ended.
    pub tracks: Vec<PluginTrackEnd>,
}

/// The outcome of one `authenticate` call, for the plugin to see in the next batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeAnswer {
    /// The token of the call this answers.
    pub token: u64,
    /// The result: empty on refusal.
    pub result: String,
    /// The error: empty on success.
    pub error: String,
}

/// A request a client made of its window, which the plugin decides on instead of the window
/// manager. Its wire name is the `request` field of an `event`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeRequest {
    Move,
    /// A resize from the side or corner the client named, `None` when it named none.
    Resize(Option<RequestEdge>),
    Maximize,
    Unmaximize,
    Fullscreen,
    Unfullscreen,
    Minimize,
    /// A taskbar asked for a minimised window to come back.
    Unminimize,
    /// A taskbar asked for the window to close. The plugin decides, and answers by calling the node's `close`.
    Close,
    /// A window asked to be put on top of its siblings.
    Raise,
    /// A window asked to go under its siblings.
    Lower,
    /// An activation token the client redeemed for its window, or a taskbar picked it; the plugin decides whether it focuses.
    Activate,
    /// The user double-clicked, middle-clicked or right-clicked the titlebar the client draws itself (`gtk_shell1`); the
    /// plugin decides what that does.
    TitlebarDoubleClick,
    TitlebarMiddleClick,
    TitlebarRightClick,
}

impl TreeRequest {
    /// The name the plugin reads in the `request` field.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Resize(_) => "resize",
            Self::Maximize => "maximize",
            Self::Unmaximize => "unmaximize",
            Self::Fullscreen => "fullscreen",
            Self::Unfullscreen => "unfullscreen",
            Self::Minimize => "minimize",
            Self::Unminimize => "unminimize",
            Self::Close => "close",
            Self::Raise => "raise",
            Self::Lower => "lower",
            Self::Activate => "activate",
            Self::TitlebarDoubleClick => "titlebar_double_click",
            Self::TitlebarMiddleClick => "titlebar_middle_click",
            Self::TitlebarRightClick => "titlebar_right_click",
        }
    }

    /// The side or corner a resize names, for the event's `edge` field.
    #[must_use]
    pub const fn edge(self) -> Option<RequestEdge> {
        match self {
            Self::Resize(edge) => edge,
            _ => None,
        }
    }
}

/// The side or corner of its window a client asks to resize from: `xdg_toplevel.resize`'s `edges`, or the size action of an
/// X11 client's `_NET_WM_MOVERESIZE`. Its wire name is the `edge` field of a `resize` request's `event`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestEdge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl RequestEdge {
    /// The name the plugin reads in the `edge` field.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
            Self::TopLeft => "top_left",
            Self::TopRight => "top_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomRight => "bottom_right",
        }
    }
}

/// The step of a grabbed touch point, as a [`TreeInput::Touch`] tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchStep {
    /// The point went down.
    Down,
    /// The point moved.
    Motion,
    /// The point lifted.
    Up,
    /// The touchscreen cancelled every point.
    Cancel,
}

/// The step of a grabbed tablet tool, as a [`TreeInput::Tablet`] tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabletStep {
    /// The tool came into proximity.
    In,
    /// The tool moved.
    Motion,
    /// The tip touched the tablet.
    Down,
    /// The tip left the tablet.
    Up,
    /// A tool button went down or up.
    Button,
    /// The tool left proximity.
    Out,
}

/// A pointer event for a plugin node, in that node's local space. The plugin decides what a press
/// or a scroll means; the compositor only reports where the ray landed.
#[derive(Clone, Copy, PartialEq)]
pub enum TreeInput {
    /// A button went down on the node.
    Press { x: f64, y: f64, button: u32 },
    /// A button came up on the node.
    Release { x: f64, y: f64, button: u32 },
    /// The ray moved over the node.
    Motion { x: f64, y: f64 },
    /// A wheel or touchpad scroll; `dx` and `dy` are pixel distances.
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },
    /// The ray entered the node.
    Enter { x: f64, y: f64 },
    /// The ray left the node it was over.
    Leave,
    /// A key went down or up while the node holds seat keyboard focus. The keysym is the
    /// layout-resolved symbol; the plugin reads it as `keysym` and `pressed` as the edge.
    Key { pressed: bool, keysym: Keysym },
    /// A touch point of a grab that takes touch; `slot` names the point until it lifts.
    Touch { step: TouchStep, slot: u32, x: f64, y: f64 },
    /// A tablet tool of a grab that takes tablets; `button` and `pressed` are a tool button's code and edge for
    /// [`TabletStep::Button`], and `pressed` is true for [`TabletStep::Down`].
    Tablet {
        step: TabletStep,
        x: f64,
        y: f64,
        button: u32,
        pressed: bool,
    },
}

/// `Debug` by hand because a key's keysym is what was typed, which in a passphrase entry is the passphrase: a
/// `{:?}` of an input, of the [`TreeFrameInput`] or [`FrameTreeEvent`] that holds it, or of a queue of them must
/// not print it. The edge is shown, the symbol is not.
impl std::fmt::Debug for TreeInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Press { x, y, button } => f
                .debug_struct("Press")
                .field("x", &x)
                .field("y", &y)
                .field("button", &button)
                .finish(),
            Self::Release { x, y, button } => f
                .debug_struct("Release")
                .field("x", &x)
                .field("y", &y)
                .field("button", &button)
                .finish(),
            Self::Motion { x, y } => f.debug_struct("Motion").field("x", &x).field("y", &y).finish(),
            Self::Scroll { x, y, dx, dy } => f
                .debug_struct("Scroll")
                .field("x", &x)
                .field("y", &y)
                .field("dx", &dx)
                .field("dy", &dy)
                .finish(),
            Self::Enter { x, y } => f.debug_struct("Enter").field("x", &x).field("y", &y).finish(),
            Self::Leave => f.write_str("Leave"),
            Self::Key { pressed, .. } => f
                .debug_struct("Key")
                .field("pressed", &pressed)
                .field("keysym", &format_args!("<redacted>"))
                .finish(),
            Self::Touch { step, slot, x, y } => f
                .debug_struct("Touch")
                .field("step", &step)
                .field("slot", &slot)
                .field("x", &x)
                .field("y", &y)
                .finish(),
            Self::Tablet {
                step,
                x,
                y,
                button,
                pressed,
            } => f
                .debug_struct("Tablet")
                .field("step", &step)
                .field("x", &x)
                .field("y", &y)
                .field("button", &button)
                .field("pressed", &pressed)
                .finish(),
        }
    }
}

impl TreeInput {
    /// The name the plugin reads in the `kind` field.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Press { .. } => "press",
            Self::Release { .. } => "release",
            Self::Motion { .. } => "motion",
            Self::Scroll { .. } => "scroll",
            Self::Enter { .. } => "enter",
            Self::Leave => "leave",
            Self::Key { .. } => "key",
            Self::Touch { step, .. } => match step {
                TouchStep::Down => "touch_down",
                TouchStep::Motion => "touch_motion",
                TouchStep::Up => "touch_up",
                TouchStep::Cancel => "touch_cancel",
            },
            Self::Tablet { step, .. } => match step {
                TabletStep::In => "tablet_in",
                TabletStep::Motion => "tablet_motion",
                TabletStep::Down => "tablet_down",
                TabletStep::Up => "tablet_up",
                TabletStep::Button => "tablet_button",
                TabletStep::Out => "tablet_out",
            },
        }
    }
}

/// The xkbcommon name of a keysym (`Escape`, `a`, `KP_Enter`), the `key` a plugin reads from a key
/// event. A keysym xkbcommon does not name reads as its hex value, as xkbcommon itself spells it.
#[must_use]
pub fn keysym_name(keysym: Keysym) -> String {
    xkb::keysym_get_name(xkb::Keysym::new(keysym.get()))
}

/// The text a keysym types, the `text` a plugin reads from a key event: `a`, `A`, `!`, a space. A key that types
/// nothing (`Return`, `Tab`, `BackSpace`, `Escape`, an arrow, a modifier) reads as the empty string, and so does a
/// control character: the plugin reads those keys by `key`, never as text to insert.
#[must_use]
pub fn keysym_text(keysym: Keysym) -> String {
    let text = xkb::keysym_to_utf8(xkb::Keysym::new(keysym.get()));
    // xkbcommon writes the character and a terminating NUL; the NUL is not part of what the key types.
    let text = text.trim_end_matches('\0');
    if text.chars().any(char::is_control) {
        String::new()
    } else {
        text.to_owned()
    }
}

/// What a delivered event says: a client request that needs policy, or a pointer edge.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeFrameInput {
    /// A client request the plugin decides on.
    Request(TreeRequest),
    /// A `move` or `resize` request a client made while its press holds the pointer, with where that press went down (global
    /// logical coordinates) and its button. A client asks for the move only once the pointer has gone some way from the press
    /// (GTK waits for its drag threshold), so the plugin's drag starts from the press and the window takes the pointer's
    /// whole way, as it does for a drag the compositor starts.
    Drag {
        request: TreeRequest,
        x: f64,
        y: f64,
        button: u32,
    },
    /// A request for the window's menu, anchored at a point in global logical coordinates: the pointer's place on the
    /// client's surface for `show_window_menu`, the window's corner for the keyboard's window-menu key. The plugin
    /// decides whether to draw one.
    Menu { x: i32, y: i32 },
    /// A request to move the window to the desktop's workspace `workspace`, the id the desktop knows it by (`window.set_workspace`
    /// naming a workspace `gnoblinctl workspace list` shows). The plugin moves it as its window menu's "Move to workspace" does.
    Workspace { workspace: String },
    /// A pointer edge over the node.
    Input(TreeInput),
    /// The node first has content. Sent once per window node, when it is created.
    Ready,
    /// The session lock went `pending`: the lock node asks the plugin to engage its lock screen.
    Requested,
    /// A claimed chord changed state. The claim is the plugin's, named by its `id`.
    Chord(ChordEvent),
    /// A claimed touchpad gesture advanced. The claim is the plugin's, named by its `id`.
    Gesture(GestureDelivery),
    /// A claimed pointer chord's drag advanced. The claim is the plugin's, named by its `claim`.
    PointerChord(PointerChordEvent),
    /// A button of a pointer a `claim_pointer` claimed went down or up. The claim is the plugin's, named by its `claim`.
    PointerButton(PointerButtonEvent),
    /// A copy of the seat's input for a `Seat.observe` the plugin made, sent to the seat node.
    Observed(ObservedInput),
}

/// The seat's input as an observation hears it, in global logical coordinates.
#[derive(Clone, Copy, PartialEq)]
pub enum ObservedInput {
    /// A key edge; `keysym` is what the layout made of it, or `None` while the session is not unlocked.
    Key { pressed: bool, keysym: Option<Keysym> },
    /// A pointer button edge at the pointer's place.
    Button { button: u32, pressed: bool, x: f64, y: f64 },
    /// The pointer's place at the end of a frame's motion.
    Motion { x: f64, y: f64 },
    /// The wheel's turns in a frame, summed, in pixels.
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },
    /// A touch point's event.
    Touch { step: TouchStep, slot: u32, x: f64, y: f64 },
}

/// `Debug` by hand for the reason [`TreeInput`]'s is: an observed key's keysym is what was typed.
impl std::fmt::Debug for ObservedInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Key { pressed, keysym } => f
                .debug_struct("Key")
                .field("pressed", &pressed)
                .field(
                    "keysym",
                    &format_args!("{}", if keysym.is_some() { "<redacted>" } else { "none" }),
                )
                .finish(),
            Self::Button { button, pressed, x, y } => f
                .debug_struct("Button")
                .field("button", &button)
                .field("pressed", &pressed)
                .field("x", &x)
                .field("y", &y)
                .finish(),
            Self::Motion { x, y } => f.debug_struct("Motion").field("x", &x).field("y", &y).finish(),
            Self::Scroll { x, y, dx, dy } => f
                .debug_struct("Scroll")
                .field("x", &x)
                .field("y", &y)
                .field("dx", &dx)
                .field("dy", &dy)
                .finish(),
            Self::Touch { step, slot, x, y } => f
                .debug_struct("Touch")
                .field("step", &step)
                .field("slot", &slot)
                .field("x", &x)
                .field("y", &y)
                .finish(),
        }
    }
}

impl ObservedInput {
    /// The `kind` the plugin reads: `observed_key`, `observed_press`, `observed_release`, `observed_motion`,
    /// `observed_scroll`, or `observed_touch_down`, `_motion`, `_up` or `_cancel`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Key { .. } => "observed_key",
            Self::Button { pressed: true, .. } => "observed_press",
            Self::Button { pressed: false, .. } => "observed_release",
            Self::Motion { .. } => "observed_motion",
            Self::Scroll { .. } => "observed_scroll",
            Self::Touch { step, .. } => match step {
                TouchStep::Down => "observed_touch_down",
                TouchStep::Motion => "observed_touch_motion",
                TouchStep::Up => "observed_touch_up",
                TouchStep::Cancel => "observed_touch_cancel",
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameTreeEvent, RequestEdge, TreeFrameInput, TreeInput, TreeRequest, keysym_name, keysym_text};
    use gnoblin_types::{Keysym, NodeId};

    #[test]
    fn debug_of_a_key_input_and_what_holds_it_never_shows_the_keysym() {
        // 0x1234 is 4660 in decimal and `1234` in hex, whichever way a derived `Debug` would have spelled it.
        let input = TreeInput::Key {
            pressed: true,
            keysym: Keysym::new(0x1234),
        };
        let held = TreeFrameInput::Input(input);
        let event = FrameTreeEvent {
            frame: 1,
            seq: 2,
            node: NodeId::new(5),
            event: held.clone(),
        };
        for shown in [
            format!("{input:?}"),
            format!("{input:#?}"),
            format!("{held:?}"),
            format!("{held:#?}"),
            format!("{event:?}"),
            format!("{event:#?}"),
            format!("{:?}", vec![event.clone()]),
        ] {
            assert!(!shown.contains("4660") && !shown.contains("1234"), "{shown}");
            assert!(!shown.contains("Keysym"), "{shown}");
            assert!(shown.contains("Key") && shown.contains("<redacted>"), "{shown}");
            assert!(shown.contains("pressed: true"), "{shown}");
        }
    }

    #[test]
    fn debug_of_a_pointer_input_still_shows_where_the_ray_landed() {
        let shown = format!(
            "{:?}",
            TreeInput::Scroll {
                x: 1.5,
                y: 2.5,
                dx: 3.0,
                dy: 4.0
            }
        );
        assert_eq!(shown, "Scroll { x: 1.5, y: 2.5, dx: 3.0, dy: 4.0 }");
    }

    #[test]
    fn a_key_that_types_a_character_reads_as_that_text_and_the_others_as_none() {
        // The failure this prevents: a text entry that cannot be typed into, or one that inserts a carriage
        // return or an escape into a passphrase. The compositor names the keysym; it also says what it types.
        for (keysym, name, text) in [
            (0x61, "a", "a"),
            (0x41, "A", "A"),
            (0x21, "exclam", "!"),
            (0x20, "space", " "),
            (0xff0d, "Return", ""),
            (0xff09, "Tab", ""),
            (0xff08, "BackSpace", ""),
            (0xff1b, "Escape", ""),
            (0xffe1, "Shift_L", ""),
            (0xff51, "Left", ""),
        ] {
            assert_eq!(keysym_name(Keysym::new(keysym)), name);
            assert_eq!(keysym_text(Keysym::new(keysym)), text, "text of {name}");
        }
    }

    #[test]
    fn an_activation_request_is_named_for_the_plugin() {
        assert_eq!(TreeRequest::Activate.name(), "activate");
    }

    #[test]
    fn every_toplevel_request_is_named_for_the_plugin() {
        for (request, name) in [
            (TreeRequest::Maximize, "maximize"),
            (TreeRequest::Unmaximize, "unmaximize"),
            (TreeRequest::Fullscreen, "fullscreen"),
            (TreeRequest::Unfullscreen, "unfullscreen"),
            (TreeRequest::Minimize, "minimize"),
            (TreeRequest::Unminimize, "unminimize"),
            (TreeRequest::Close, "close"),
            (TreeRequest::Raise, "raise"),
            (TreeRequest::Lower, "lower"),
            (TreeRequest::Resize(Some(RequestEdge::TopLeft)), "resize"),
        ] {
            assert_eq!(request.name(), name);
        }
    }

    #[test]
    fn a_resize_names_the_edge_its_client_named_and_no_other_request_names_one() {
        assert_eq!(
            TreeRequest::Resize(Some(RequestEdge::BottomRight))
                .edge()
                .map(RequestEdge::name),
            Some("bottom_right")
        );
        assert_eq!(TreeRequest::Resize(None).edge(), None);
        assert_eq!(TreeRequest::Move.edge(), None);
    }
}

/// The state a claimed chord changed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordState {
    /// The chord was pressed.
    Press,
    /// The chord was released.
    Release,
}

/// A claimed chord changed state, for the plugin that claimed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChordEvent {
    /// The claim's id, as the plugin allocated it.
    pub id: i64,
    /// The chord, canonicalised by the compositor.
    pub chord: String,
    /// What changed.
    pub state: ChordState,
}

/// How far a claimed pointer chord's drag has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerChordPhase {
    /// The chord's button was pressed with its modifiers held.
    Start,
    /// The pointer moved with the button down. At most one per frame.
    Update,
    /// The button was released.
    End,
    /// The compositor ended the drag itself: the session locked, or the pointer left.
    Cancel,
}

impl PointerChordPhase {
    /// The name the plugin reads in the `phase` field.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Update => "update",
            Self::End => "end",
            Self::Cancel => "cancel",
        }
    }
}

/// A claimed pointer chord's drag advanced, for the plugin that claimed it.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerChordEvent {
    /// What happened.
    pub phase: PointerChordPhase,
    /// The claim's id, as the plugin allocated it.
    pub claim: i64,
    /// The pointer's place in global logical coordinates.
    pub x: f64,
    pub y: f64,
    /// The pointer's movement since the press.
    pub dx: f64,
    pub dy: f64,
    /// The chord's button number: 1 left, 2 middle, 3 right, 8 back, 9 forward.
    pub button: u8,
    /// The chord's modifiers as the chord spells them, empty for a chord of a bare button.
    pub modifiers: String,
    /// The input event's time in milliseconds.
    pub time: u32,
}

/// A button of a claimed pointer changed state, for the plugin that claimed the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerButtonEvent {
    /// The claim's id, as the plugin allocated it.
    pub claim: i64,
    /// The button's `evdev` code.
    pub button: u32,
    /// Whether the button went down.
    pub pressed: bool,
    /// The pointer's place in global logical coordinates.
    pub x: f64,
    pub y: f64,
    /// The input event's time in milliseconds.
    pub time: u32,
}

/// One event for a node. `frame` is the frame that delivered it; `seq` numbers the events of
/// one tree monotonically.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameTreeEvent {
    pub frame: u64,
    pub seq: u64,
    pub node: NodeId,
    pub event: TreeFrameInput,
}

/// One transaction for each top-level node the plugin made that is not in `keep`: the compositor's nodes it had
/// parented inside go back under the root, then the node and what is left of its subtree is destroyed. A node is
/// top-level when its parent is the compositor's or it has none. One transaction each, so a refusal (a popup the
/// compositor parented inside the subtree cannot be moved out) leaves only that subtree behind.
fn reap_transactions(scene: &Scene, keep: &BTreeSet<NodeId>) -> Vec<TreeTransaction> {
    let plugin_owned = |id: NodeId| scene.node(id).is_some_and(|node| node.owner() == Actor::Plugin);
    let mut reaped = Vec::new();
    for id in scene.node_ids() {
        if !plugin_owned(id) || keep.contains(&id) || scene.parent(id).is_some_and(plugin_owned) {
            continue;
        }
        let mut ops = Vec::new();
        let mut pending = vec![id];
        while let Some(node) = pending.pop() {
            for child in scene.children(node).unwrap_or_default().iter().copied() {
                if plugin_owned(child) {
                    pending.push(child);
                } else if let Some(root) = scene.root() {
                    ops.push(TreeOp::Insert {
                        node: child,
                        parent: root,
                        index: None,
                    });
                }
            }
        }
        ops.push(TreeOp::Destroy { node: id });
        reaped.push(TreeTransaction::new(ops));
    }
    // The claims a plugin wrote on an observer's controllers go with it: the node is the XR program's and stays, but
    // nothing is left to give a claim back, so the program would withhold the input from its windows for ever.
    for id in scene.node_ids() {
        let claims = matches!(scene.value(id, "claimed"), Some(TreeValue::ListText(items)) if !items.is_empty());
        if claims && scene.class(id) == Some("controller") {
            reaped.push(TreeTransaction::new(vec![TreeOp::Set {
                node: id,
                key: "claimed".to_owned(),
                value: TreeValue::ListText(Vec::new()),
                timing: None,
            }]));
        }
    }
    reaped
}

/// The sending side of the tree queue. Clones share one queue.
#[derive(Clone, Default)]
pub struct TreeQueue {
    inner: Arc<TreeShared>,
}

/// The queue's state, the hook that wakes the frame loop when work is queued, and the signal a frame that waits for a
/// transaction hears ([`TreeFrame::await_submission`]).
#[derive(Default)]
struct TreeShared {
    queued: Mutex<TreeQueued>,
    wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
    submitted: Condvar,
}

impl TreeQueue {
    /// Sets the hook that wakes the frame loop when work is queued. The first hook set stays;
    /// the session sets it once, before the socket starts queuing.
    pub fn on_submit(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.inner.wake.set(Box::new(wake));
    }

    /// Queues `transaction` for the next frame that drains the queue. `base` is the serial
    /// the transaction was built against; `admitted` is asked when the transaction applies and
    /// refuses it `not-privileged` when it answers false; `reply` receives the serial after the
    /// frame that answered it, and the result. A transaction is answered in the frame that applies
    /// or refuses it; within a frame, replies keep arrival order.
    pub fn submit(
        &self,
        base: u64,
        transaction: TreeTransaction,
        admitted: impl Fn() -> bool + Send + 'static,
        reply: impl FnOnce(u64, Result<TreeApplied, TreeRefusal>) + Send + 'static,
    ) {
        self.lock().submissions.push_back(Submission {
            base,
            transaction,
            admitted: Box::new(admitted),
            reply: Box::new(reply),
        });
        self.inner.submitted.notify_all();
        self.wake();
    }

    /// Queues the destruction of every node a plugin made, for the next frame: its connection has closed, and
    /// nothing is left to destroy them or to keep them in step. Windows and other compositor nodes the plugin had
    /// put under one of its nodes go back under the root first. `keep` is asked when the frame runs, and names the
    /// plugin-made nodes that belong to someone else (an observer's seats).
    pub fn reap_plugin_nodes(&self, keep: impl FnOnce() -> BTreeSet<NodeId> + Send + 'static) {
        self.lock().reaps.push(Box::new(keep));
        self.wake();
    }

    /// Queues `read` to run at the start of the next frame, before that frame's
    /// transactions, with the scene as the last published batch left it and that serial.
    pub fn read(&self, read: impl FnOnce(&mut Scene, u64) + Send + 'static) {
        self.lock().reads.push(Box::new(read));
        self.wake();
    }

    fn wake(&self) {
        if let Some(wake) = self.inner.wake.get() {
            wake();
        }
    }

    fn lock(&self) -> MutexGuard<'_, TreeQueued> {
        self.inner
            .queued
            .lock()
            .expect("the tree queue lock is never held across a callback")
    }

    /// Waits until a transaction is queued, for at most `limit`, and answers whether one is.
    fn await_submission(&self, limit: Duration) -> bool {
        let queued = self.lock();
        let (queued, _) = self
            .inner
            .submitted
            .wait_timeout_while(queued, limit, |queued| queued.submissions.is_empty())
            .expect("the tree queue lock is never held across a callback");
        !queued.submissions.is_empty()
    }
}

/// What a compositor hands the tree when it starts: the queue the socket feeds, the schema
/// the transactions are checked against, and where each published batch goes.
#[derive(Clone)]
pub struct TreeHooks {
    /// The queue the plugin's transactions and reads wait in.
    pub queue: TreeQueue,
    /// The schema the transactions are checked against.
    pub classes: Arc<dyn ClassInfo + Send + Sync>,
    /// Whether a holder is attached. Compositor changes drained while none is publish nothing.
    pub attached: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Receives each batch a frame publishes, in publication order, on the frame's thread.
    pub publish: Arc<dyn Fn(TreeBatch) + Send + Sync>,
}

impl std::fmt::Debug for TreeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TreeHooks").finish_non_exhaustive()
    }
}

impl Default for TreeHooks {
    fn default() -> Self {
        Self {
            queue: TreeQueue::default(),
            classes: Arc::new(NoClasses),
            attached: Arc::new(|| true),
            publish: Arc::new(|_| {}),
        }
    }
}

/// The schema of a compositor that has not been configured: no class exists, so every
/// `new` is refused.
struct NoClasses;

impl ClassInfo for NoClasses {
    fn has_class(&self, _class: &str) -> bool {
        false
    }

    fn property(&self, _class: &str, _key: &str) -> Option<PropertyInfo> {
        None
    }

    fn has_method(&self, _class: &str, _method: &str) -> bool {
        false
    }
}

/// The compositor's side of the tree: the queue, the schema the transactions are checked
/// against, the serial, and the hook each published batch goes to.
pub struct TreeFrame {
    queue: TreeQueue,
    classes: Arc<dyn ClassInfo + Send + Sync>,
    serial: u64,
    /// Receives each batch a frame publishes, before that frame's replies are sent.
    publish: Arc<dyn Fn(TreeBatch) + Send + Sync>,
    /// Whether a holder is attached; see [`TreeHooks::attached`].
    attached: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The nodes each recent published batch changed, for the stale-base check.
    revisions: TreeRevisions,
    /// Whether the last drain published pointer motion: the seat's pointer moved, a claimed pointer chord's drag
    /// advanced, or a plugin node heard the pointer move over it.
    published_motion: bool,
    /// Whether the last drain took transactions the holder submitted, whether they applied or not.
    drained_submissions: bool,
    /// Transactions the budget deferred. Each is checked against its base when it applies, and
    /// runs first in the next frame.
    deferred: VecDeque<Submission>,
    /// Changes the compositor made itself since the last frame, announced in the next batch ahead of the plugin's changes.
    compositor: Vec<TreeChange>,
    /// Request events recorded since the last frame, delivered in the next batch.
    events: Vec<FrameTreeEvent>,
    /// Pointer inputs the applied transactions sent since the compositor last took them, in op order.
    inputs: Vec<SeatInput>,
    /// The sequence number of the last event recorded.
    next_seq: u64,
    /// The number of frames drained; an event carries the frame that delivered it.
    frames: u64,
    /// Seat `claim` and `unclaim` calls the applied transactions made, in op order, for the
    /// compositor to apply.
    claims: Vec<TreeCall>,
    /// `authenticate` calls the applied transactions made, in op order, for the compositor to check.
    authentications: Vec<TreeCall>,
    /// `lock` calls the applied transactions made, in op order, for the compositor to run.
    lock_calls: Vec<TreeCall>,
    /// Window nodes whose `maximised`, `fullscreen`, `minimised`, `tiled`, `width` or `height` the plugin wrote, in the order
    /// the writes applied, for the compositor to answer with a configure.
    window_writes: Vec<NodeId>,
    /// Window nodes whose `width` or `height` the plugin wrote, each once, in the order the writes applied: the size the
    /// compositor asks the client for next is the one the node holds after them.
    window_sizes: Vec<NodeId>,
    /// Window nodes whose `x`, `y`, `width` or `height` the plugin wrote at once, each with the `resize_edges` in effect at
    /// its last such write, in the order the transactions applied, for the compositor to hold a resize's far edge where the
    /// latest write puts it.
    window_rects: Vec<(NodeId, Vec<String>)>,
    /// Window nodes the plugin host said are placed (`placed` ops), in the order they applied, each once.
    placed: Vec<NodeId>,
    /// Nodes whose `pin` or `pin_offset` the plugin wrote, each once, in the order the writes applied: the compositor works out
    /// the places they ask for.
    pin_writes: Vec<NodeId>,
    /// Method calls on window nodes (`close`), in op order, for the compositor to run.
    window_calls: Vec<TreeCall>,
    /// `capture` calls on View nodes, in op order, for the compositor to answer. The text is the path to write.
    view_captures: Vec<TreeCall>,
    /// `apply` calls on screen nodes, in op order, for the compositor to run through the output engine. The text is the
    /// request; the compositor answers each under its token.
    output_calls: Vec<TreeCall>,
    /// What the plugin's writes to animated properties asked of the compositor's tracks, in op
    /// order, for the compositor to play or end. A pending track is not held in the batch: the
    /// compositor decides how it lands, so reduced motion is applied where the tracks are.
    motion: Vec<Motion>,
    /// Answers to authentications, published with the next batch.
    answers: Vec<TreeAnswer>,
    /// Ends of the plugin's timed `set`s, published with the next batch.
    tracks: Vec<PluginTrackEnd>,
    /// Nodes the published batches destroyed, with the subtrees they took, since the compositor last
    /// took them. A destroyed seat takes its claims with it.
    destroyed: Vec<NodeId>,
    /// The nodes the last reaping frame left alone (an observer's seats), until the compositor takes them. A
    /// reap is a plugin that detached, so every seat claim on a node not named here was the plugin's and goes.
    reaped: Option<BTreeSet<NodeId>>,
}

impl Default for TreeFrame {
    fn default() -> Self {
        Self::new()
    }
}

impl TreeFrame {
    /// An empty tree at serial 0 with the hooks the compositor configured.
    #[must_use]
    pub fn with_hooks(hooks: TreeHooks) -> Self {
        Self {
            queue: hooks.queue,
            classes: hooks.classes,
            publish: hooks.publish,
            attached: hooks.attached,
            serial: 0,
            deferred: VecDeque::new(),
            compositor: Vec::new(),
            events: Vec::new(),
            inputs: Vec::new(),
            next_seq: 0,
            frames: 0,
            claims: Vec::new(),
            authentications: Vec::new(),
            lock_calls: Vec::new(),
            window_writes: Vec::new(),
            window_sizes: Vec::new(),
            window_rects: Vec::new(),
            placed: Vec::new(),
            pin_writes: Vec::new(),
            window_calls: Vec::new(),
            view_captures: Vec::new(),
            output_calls: Vec::new(),
            motion: Vec::new(),
            answers: Vec::new(),
            tracks: Vec::new(),
            destroyed: Vec::new(),
            reaped: None,
            revisions: TreeRevisions::new(),
            published_motion: false,
            drained_submissions: false,
        }
    }

    /// An empty tree at serial 0 that refuses every class and publishes nowhere.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hooks(TreeHooks::default())
    }

    /// Whether the last drain published pointer motion: what a plugin that drags a window answers.
    pub(crate) const fn published_motion(&self) -> bool {
        self.published_motion
    }

    /// Whether the last drain took transactions the holder submitted: during a drag, that the plugin answers it.
    pub(crate) const fn drained_submissions(&self) -> bool {
        self.drained_submissions
    }

    /// Waits until a transaction is queued, for at most `limit`, and answers whether one is. A frame that published
    /// a drag's motion waits this long for the holder's answer, so it lands in the frame that published the motion and
    /// not in the one after.
    pub(crate) fn await_submission(&self, limit: Duration) -> bool {
        self.queue.await_submission(limit)
    }

    /// A handle for queuing reads and transactions. It may be held off the frame's thread.
    #[must_use]
    pub fn queue(&self) -> TreeQueue {
        self.queue.clone()
    }

    /// The serial of the last published batch.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// Records a change the compositor made to the scene itself. It is published in the next
    /// batch that a frame builds, ahead of the plugin's changes in that frame. The scene holds
    /// the change already, so it is recorded before the next drain: a read in that drain sees it.
    pub fn record(&mut self, change: TreeChange) {
        self.compositor.push(change);
    }

    /// Records a request event for `node`, delivered to the plugin in the next batch.
    pub fn event(&mut self, node: NodeId, request: TreeRequest) {
        self.push_event(node, TreeFrameInput::Request(request));
    }

    /// Records a `move` or `resize` request for `node` made while a press of `button` at `(x, y)` (global logical) holds the
    /// pointer, delivered to the plugin in the next batch.
    pub fn drag_request(&mut self, node: NodeId, request: TreeRequest, (x, y): (f64, f64), button: u32) {
        self.push_event(node, TreeFrameInput::Drag { request, x, y, button });
    }

    /// Records a window-menu request for `node` at the anchor `(x, y)`, delivered to the plugin in the next batch.
    pub fn menu(&mut self, node: NodeId, x: i32, y: i32) {
        self.push_event(node, TreeFrameInput::Menu { x, y });
    }

    /// Records a request to move the window `node` to the desktop's workspace `workspace`, delivered to the plugin in the next batch.
    pub fn move_to_workspace(&mut self, node: NodeId, workspace: String) {
        self.push_event(node, TreeFrameInput::Workspace { workspace });
    }

    /// Records that `node` has content for the first time, delivered to the plugin in the next batch.
    pub fn ready(&mut self, node: NodeId) {
        self.push_event(node, TreeFrameInput::Ready);
    }

    /// Records that the session lock asked for the lock screen on the lock `node`, delivered to
    /// the plugin in the next batch.
    pub fn requested(&mut self, node: NodeId) {
        self.push_event(node, TreeFrameInput::Requested);
    }

    /// Records a claimed chord changing state on the seat `node`, delivered to the plugin in the
    /// next batch.
    pub fn chord(&mut self, node: NodeId, event: ChordEvent) {
        self.push_event(node, TreeFrameInput::Chord(event));
    }

    /// Records a claimed pointer chord's drag advancing on the seat `node`, delivered to the plugin in the next batch.
    pub fn pointer_chord(&mut self, node: NodeId, event: PointerChordEvent) {
        self.push_event(node, TreeFrameInput::PointerChord(event));
    }

    /// Records a button of a claimed pointer changing state on the seat `node`, delivered to the plugin in the next batch.
    pub fn pointer_button(&mut self, node: NodeId, event: PointerButtonEvent) {
        self.push_event(node, TreeFrameInput::PointerButton(event));
    }

    /// Records a claimed gesture advancing on the seat `node`, delivered to the plugin in the next batch.
    pub fn gesture(&mut self, node: NodeId, delivery: GestureDelivery) {
        self.push_event(node, TreeFrameInput::Gesture(delivery));
    }

    /// Records a pointer edge over `node`, delivered to the plugin in the next batch.
    pub fn input(&mut self, node: NodeId, input: TreeInput) {
        self.push_event(node, TreeFrameInput::Input(input));
    }

    /// Records an observation of the seat's input for the seat node `node`, delivered in the next batch. A motion after
    /// the node's last observed event, when that was a motion, moves it; a turn of the wheel after a turn adds to it; so a
    /// batch holds one motion and one scroll between any two other observed edges.
    pub fn observe(&mut self, node: NodeId, input: ObservedInput) {
        let last = self.events.iter_mut().rev().find_map(|event| match &mut event.event {
            TreeFrameInput::Observed(observed) if event.node == node => Some(observed),
            _ => None,
        });
        match (last, input) {
            (Some(ObservedInput::Motion { x, y }), ObservedInput::Motion { x: to_x, y: to_y }) => {
                (*x, *y) = (to_x, to_y);
            }
            (
                Some(ObservedInput::Scroll { x, y, dx, dy }),
                ObservedInput::Scroll {
                    x: at_x,
                    y: at_y,
                    dx: more_x,
                    dy: more_y,
                },
            ) => {
                (*x, *y) = (at_x, at_y);
                *dx += more_x;
                *dy += more_y;
            }
            _ => self.push_event(node, TreeFrameInput::Observed(input)),
        }
    }

    fn push_event(&mut self, node: NodeId, event: TreeFrameInput) {
        self.next_seq += 1;
        self.events.push(FrameTreeEvent {
            frame: 0,
            seq: self.next_seq,
            node,
            event,
        });
    }

    /// Take the pointer inputs the applied transactions sent, in op order, for the compositor to
    /// deliver to clients.
    pub fn take_inputs(&mut self) -> Vec<SeatInput> {
        std::mem::take(&mut self.inputs)
    }

    /// Take the seat `claim` and `unclaim` calls the applied transactions made, in op order, for
    /// the compositor to apply.
    pub fn take_claims(&mut self) -> Vec<TreeCall> {
        std::mem::take(&mut self.claims)
    }

    /// Take the `authenticate` calls the applied transactions made, in op order, for the compositor
    /// to check against the session's password.
    pub fn take_authentications(&mut self) -> Vec<TreeCall> {
        std::mem::take(&mut self.authentications)
    }

    /// Take the `lock` calls the applied transactions made, in op order, for the compositor to run.
    pub fn take_lock_calls(&mut self) -> Vec<TreeCall> {
        std::mem::take(&mut self.lock_calls)
    }

    /// Take the window nodes the plugin wrote state or size on since the last take, each once, for the
    /// compositor to turn into configures.
    pub fn take_window_writes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.window_writes)
    }

    /// Take the window nodes the plugin wrote a `width` or `height` on since the last take, each once.
    pub fn take_window_sizes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.window_sizes)
    }

    /// Take the window nodes whose rectangle the plugin's transactions wrote at once since the last take, each with the
    /// `resize_edges` in effect at its last such write, in the order the transactions applied.
    pub fn take_window_rects(&mut self) -> Vec<(NodeId, Vec<String>)> {
        std::mem::take(&mut self.window_rects)
    }

    /// Take the window nodes the plugin host said are placed since the last take, each once.
    pub fn take_placed(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.placed)
    }

    /// Take the nodes the plugin wrote a `pin` or `pin_offset` on since the last take, each once.
    pub fn take_pin_writes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.pin_writes)
    }

    /// Take the method calls made on window nodes since the last take, in op order, for the compositor to run.
    pub fn take_window_calls(&mut self) -> Vec<TreeCall> {
        std::mem::take(&mut self.window_calls)
    }

    /// Take the `capture` calls made on View nodes since the last take, in op order, for the compositor to answer.
    pub fn take_view_captures(&mut self) -> Vec<TreeCall> {
        std::mem::take(&mut self.view_captures)
    }

    /// Take the `apply` calls made on screen nodes since the last take, in op order, for the compositor to run.
    pub fn take_output_calls(&mut self) -> Vec<TreeCall> {
        std::mem::take(&mut self.output_calls)
    }

    /// Take the motion the plugin asked for since the last take, in the order the writes applied,
    /// for the compositor to play. It is not published to the plugin: a mirror learns the target
    /// from the change.
    pub fn take_motion(&mut self) -> Vec<Motion> {
        std::mem::take(&mut self.motion)
    }

    /// Queue the answer to an `authenticate` call; the next published batch carries it to the plugin.
    /// An answer changes no scene, so it bumps no serial.
    pub fn answer(&mut self, token: u64, result: String, error: String) {
        self.answers.push(TreeAnswer { token, result, error });
        // The answer rides the next published batch, so a frame must run to publish it.
        self.queue.wake();
    }

    /// Queue the end of a timed `set` of the plugin; the next published batch carries it as `track_ended`. It changes
    /// no scene, so it bumps no serial.
    pub fn track_ended(&mut self, end: PluginTrackEnd) {
        self.tracks.push(end);
        // It rides the next published batch, so a frame must run to publish it.
        self.queue.wake();
    }

    /// Take the nodes the published batches destroyed since the last take, for the compositor to
    /// drop the seat claims they held.
    pub fn take_destroyed(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.destroyed)
    }

    /// Take the nodes a plugin's detach left alone since the last take, or `None` when no plugin detached. The
    /// compositor drops every seat claim made on any other node: those claims were the detached plugin's, and a
    /// claim outlives no connection.
    pub fn take_reaped(&mut self) -> Option<BTreeSet<NodeId>> {
        self.reaped.take()
    }

    /// Runs the frame's tree work against `scene`: reads, then transactions in arrival
    /// order until the budget is spent, then one batch if anything changed, then the
    /// replies. When a read waits and the compositor's own changes are announced, they go
    /// out first in a batch of their own, so the read sees what the published batches hold.
    /// `now` is read once at the start, and once before each transaction after
    /// the first, so a test can drive the budget with a clock of its own.
    pub fn drain(&mut self, scene: &mut Scene, now: impl Fn() -> Instant) {
        self.drain_held(scene, now).send();
    }

    /// [`TreeFrame::drain`], with the replies held until [`DrainedReplies::send`]. The frame's owner sends them after the
    /// work the replies promise: a mark is acknowledged only once the captures it ends have ended.
    pub(crate) fn drain_held(&mut self, scene: &mut Scene, now: impl Fn() -> Instant) -> DrainedReplies {
        let start = now();
        self.frames += 1;
        let frame = self.frames;
        // The compositor's own changes (seat and screen nodes) are already in the scene. With a
        // holder or an observer attached they are announced in this frame, ahead of the plugin's
        // changes, so each connection hears of them once. With none, nobody has heard of them:
        // the attach snapshot read carries them, so they are dropped here and bump no serial.
        let mut announced = std::mem::take(&mut self.compositor);
        if !(self.attached)() {
            announced.clear();
        }
        let (reads, reaps, arrived) = {
            let mut queue = self.queue.lock();
            (
                std::mem::take(&mut queue.reads),
                std::mem::take(&mut queue.reaps),
                std::mem::take(&mut queue.submissions),
            )
        };
        self.drained_submissions = !arrived.is_empty();
        // A read sees the scene as the last published batch left it, and the announced changes are in the scene
        // already. So when a read waits they are published first, in a batch of their own, and the read is at that
        // batch's serial. Announced in the frame's own batch instead, they would reach a holder that attaches in
        // this read (while an observer keeps the tree attached) after a snapshot that holds them already: the
        // holder's mirror would hear of a node the compositor made twice.
        let (mut gone, ahead_moved) = if !reads.is_empty() && !announced.is_empty() {
            self.publish_ahead(scene, std::mem::take(&mut announced))
        } else {
            (Vec::new(), false)
        };
        let frame_serial = self.serial;
        for read in reads {
            read(&mut *scene, frame_serial);
        }
        // A detached plugin's nodes go first: the reads above (an attach among them) have seen the tree as the
        // plugin left it, and the batch below tells that holder what went.
        let mut reaped: Vec<Submission> = Vec::new();
        for keep in reaps {
            let keep = keep();
            reaped.extend(
                reap_transactions(scene, &keep)
                    .into_iter()
                    .map(|transaction| Submission {
                        base: frame_serial,
                        transaction,
                        admitted: Box::new(|| true),
                        reply: Box::new(|_, _| {}),
                    }),
            );
            self.reaped = Some(keep);
        }

        // Deferred work came first, then arrivals in arrival order. Every transaction is checked
        // when it applies, against the batches published since its base and the changes this
        // frame has already applied. A stale one that conflicts is refused here; one that does not
        // conflict still lands.
        let mut queue: VecDeque<Submission> = reaped
            .into_iter()
            .chain(self.deferred.drain(..))
            .chain(arrived)
            .collect();
        // Compositor changes lead the batch, ahead of the plugin's transaction changes.
        let mut batch = TreeBatch {
            changes: announced,
            ..TreeBatch::default()
        };
        batch.events = std::mem::take(&mut self.events)
            .into_iter()
            .map(|event| FrameTreeEvent { frame, ..event })
            .collect();
        let mut changed = !batch.changes.is_empty();
        let mut attempted = 0usize;
        let mut spent = false;
        let mut replies: Vec<(Reply, Result<TreeApplied, TreeRefusal>)> = Vec::new();
        while let Some(submission) = queue.pop_front() {
            // The first transaction of a frame always runs; after it, the budget decides.
            spent = spent || (attempted > 0 && now().saturating_duration_since(start) >= TREE_FRAME_BUDGET);
            if spent {
                self.deferred.push_back(submission);
                continue;
            }
            attempted += 1;
            let result = if !(submission.admitted)() {
                Err(TreeRefusal {
                    failed_op: -1,
                    code: Code::NotPrivileged,
                })
            } else {
                let fresh = self.revisions.check(
                    submission.base,
                    self.serial,
                    &batch.changes,
                    &submission.transaction,
                    &schema_readonly(scene, self.classes.as_ref()),
                );
                let rects = window_rect_writes(scene, &submission.transaction);
                fresh
                    .and_then(|()| {
                        validate_and_apply(scene, self.classes.as_ref(), Actor::Plugin, submission.transaction)
                    })
                    .inspect(|_| self.window_rects.extend(rects))
            };
            match result {
                Ok(mut done) => {
                    // A `lock` or a `heartbeat` call changes no node and is the compositor's alone: no batch carries
                    // it, so it must not advance the serial either, or every mirror that reads batches in order sees a
                    // gap.
                    let plugin_calls = done.calls.iter().any(|call| {
                        !(scene.class(call.node) == Some("lock")
                            && matches!(call.method.as_str(), "lock" | "heartbeat"))
                    });
                    changed |= !(done.changes.is_empty() && done.motion.is_empty() && !plugin_calls);
                    self.inputs.extend(done.inputs.iter().copied());
                    // The calls move into the batch, and the seat claims and password checks move out to
                    // the compositor: each call has exactly one owner from here, so a password is never
                    // copied out of it.
                    let (claims, rest): (Vec<TreeCall>, Vec<TreeCall>) =
                        std::mem::take(&mut done.calls).into_iter().partition(|call| {
                            scene.class(call.node) == Some("seat")
                                && matches!(
                                    call.method.as_str(),
                                    "claim"
                                        | "claim_gesture"
                                        | "claim_touch_gesture"
                                        | "claim_device"
                                        | "claim_pointer"
                                        | "claim_region"
                                        | "grab"
                                        | "ungrab"
                                        | "unclaim"
                                        | "observe"
                                        | "send_key"
                                        | "send_button"
                                        | "send_motion"
                                        | "send_axis"
                                        | "commit_text"
                                        | "select_input_source"
                                )
                        });
                    let (auths, calls): (Vec<TreeCall>, Vec<TreeCall>) = rest
                        .into_iter()
                        .partition(|call| scene.class(call.node) == Some("lock") && call.method == "authenticate");
                    // A `lock` is the compositor's to run: it has no answer, the lock's `state` is it.
                    let (locks, calls): (Vec<TreeCall>, Vec<TreeCall>) = calls
                        .into_iter()
                        .partition(|call| scene.class(call.node) == Some("lock") && call.method == "lock");
                    // A `heartbeat` has no answer and changes nothing: the compositor draws no lock screen of its own, so
                    // there is no lease for it to renew. It is taken out so it is never handed back to the plugin.
                    let (_beats, calls): (Vec<TreeCall>, Vec<TreeCall>) = calls
                        .into_iter()
                        .partition(|call| scene.class(call.node) == Some("lock") && call.method == "heartbeat");
                    // A `capture` writes the View's picture where the plugin names: the compositor checks the path
                    // and the lock and answers, so the plugin is never handed the call back.
                    let (captures, calls): (Vec<TreeCall>, Vec<TreeCall>) = calls
                        .into_iter()
                        .partition(|call| scene.class(call.node) == Some("view") && call.method == "capture");
                    self.view_captures.extend(captures);
                    // An output `apply` (or `apply_together`) is the compositor's to run and answer: the plugin is never
                    // handed it back.
                    let (applies, calls): (Vec<TreeCall>, Vec<TreeCall>) = calls.into_iter().partition(|call| {
                        scene.class(call.node) == Some("screen")
                            && matches!(call.method.as_str(), "apply" | "apply_together")
                    });
                    self.output_calls.extend(applies);
                    self.authentications.extend(auths);
                    self.lock_calls.extend(locks);
                    self.claims.extend(claims);
                    for change in &done.changes {
                        if let TreeChange::Set { node, key, .. } = change
                            && matches!(
                                key.as_str(),
                                "maximised" | "fullscreen" | "minimised" | "tiled" | "tiled_edges" | "width" | "height"
                            )
                            && scene.class(*node) == Some("window")
                            && !self.window_writes.contains(node)
                        {
                            self.window_writes.push(*node);
                        }
                        if let TreeChange::Set { node, key, .. } = change
                            && matches!(key.as_str(), "width" | "height")
                            && scene.class(*node) == Some("window")
                            && !self.window_sizes.contains(node)
                        {
                            self.window_sizes.push(*node);
                        }
                        if let TreeChange::Set { node, key, .. } = change
                            && matches!(key.as_str(), "pin" | "pin_offset")
                            && !self.pin_writes.contains(node)
                        {
                            self.pin_writes.push(*node);
                        }
                    }
                    for node in done.placed.drain(..) {
                        if !self.placed.contains(&node) {
                            self.placed.push(node);
                        }
                    }
                    self.window_calls.extend(
                        calls
                            .iter()
                            .filter(|call| scene.class(call.node) == Some("window"))
                            .cloned(),
                    );
                    batch.changes.extend(done.changes.iter().cloned());
                    self.motion.extend(done.motion.iter().cloned());
                    batch.calls.extend(calls);
                    replies.push((submission.reply, Ok(done)));
                }
                Err(refusal) => replies.push((submission.reply, Err(refusal))),
            }
        }
        // The compositor announced its own destroys and the plugin's applied ones alike; both
        // leave the seat claims they held with nothing to fire. An event for a node this frame
        // destroyed is dropped at send (F30): the plugin hears of the destroy, not of the input.
        gone.extend(destroyed_by(&batch.changes));
        if !gone.is_empty() {
            batch.events.retain(|event| !gone.contains(&event.node));
        }
        self.destroyed.extend(gone);
        if changed {
            self.serial += 1;
            self.revisions.record(
                self.serial,
                &batch.changes,
                &schema_readonly(scene, self.classes.as_ref()),
            );
        }
        batch.answers = std::mem::take(&mut self.answers);
        batch.tracks = std::mem::take(&mut self.tracks);
        let published = changed || !batch.events.is_empty() || !batch.answers.is_empty() || !batch.tracks.is_empty();
        self.published_motion = ahead_moved || (published && carries_pointer_motion(scene, &batch));
        if published {
            batch.serial = self.serial;
            (self.publish)(batch);
        }
        DrainedReplies {
            serial: self.serial,
            replies,
        }
    }

    /// Publishes the compositor's own changes recorded since the last drain in a batch of their own, so a change made after
    /// the frame's drain (a pinned node's place, worked out from the size a commit gave its window) reaches the holder in the
    /// frame that made it and not at the loop's next turn. With nobody attached they are dropped, as a drain drops them.
    pub(crate) fn publish_compositor(&mut self, scene: &Scene) {
        let announced = std::mem::take(&mut self.compositor);
        if announced.is_empty() || !(self.attached)() {
            return;
        }
        self.publish_ahead(scene, announced);
    }

    /// Publishes `changes`, the compositor's own, in a batch of their own at the next serial, ahead of the frame's reads.
    /// Returns the nodes they destroyed and whether they moved the seat's pointer, which the frame counts with its own batch.
    fn publish_ahead(&mut self, scene: &Scene, changes: Vec<TreeChange>) -> (Vec<NodeId>, bool) {
        self.serial += 1;
        self.revisions
            .record(self.serial, &changes, &schema_readonly(scene, self.classes.as_ref()));
        let batch = TreeBatch {
            serial: self.serial,
            changes,
            ..TreeBatch::default()
        };
        let gone = destroyed_by(&batch.changes);
        let moved = carries_pointer_motion(scene, &batch);
        (self.publish)(batch);
        (gone, moved)
    }
}

/// The nodes `changes` destroyed, each with the subtree it took.
fn destroyed_by(changes: &[TreeChange]) -> Vec<NodeId> {
    changes
        .iter()
        .filter_map(|change| match change {
            TreeChange::Destroyed { removed, .. } => Some(removed.iter().copied()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Whether `batch` tells the holder the pointer moved: the seat's pointer was written, a claimed pointer chord's drag
/// advanced, or a plugin node heard the pointer move over it. A drag's `start` is the press, not motion.
fn carries_pointer_motion(scene: &Scene, batch: &TreeBatch) -> bool {
    let seat_moved = batch.changes.iter().any(|change| {
        matches!(change, TreeChange::Set { node, key, .. }
            if matches!(key.as_str(), "pointer_x" | "pointer_y") && scene.class(*node) == Some("seat"))
    });
    seat_moved
        || batch.events.iter().any(|event| match &event.event {
            TreeFrameInput::PointerChord(chord) => chord.phase == PointerChordPhase::Update,
            TreeFrameInput::Input(input) => matches!(input, TreeInput::Motion { .. }),
            _ => false,
        })
}

/// The replies a frame's drain answered, held until [`DrainedReplies::send`].
#[must_use = "the replies reach the plugin only through send"]
pub(crate) struct DrainedReplies {
    serial: u64,
    replies: Vec<(Reply, Result<TreeApplied, TreeRefusal>)>,
}

impl DrainedReplies {
    /// Sends each reply, with the serial the drain published.
    pub(crate) fn send(self) {
        for (reply, result) in self.replies {
            reply(self.serial, result);
        }
    }
}

/// The window nodes `transaction` writes the `x`, `y`, `width` or `height` of at once (not as an animation), each once,
/// with the `resize_edges` in effect at its last such write: what `scene` holds before the transaction, or what an earlier
/// op of it wrote. A resize's last step written before the edges are cleared in one transaction is a step of the resize.
fn window_rect_writes(scene: &Scene, transaction: &TreeTransaction) -> Vec<(NodeId, Vec<String>)> {
    let mut nodes: Vec<(NodeId, Vec<String>)> = Vec::new();
    let mut edges: Vec<(NodeId, Vec<String>)> = Vec::new();
    for op in &transaction.ops {
        let TreeOp::Set {
            node,
            key,
            value,
            timing,
            ..
        } = op
        else {
            continue;
        };
        if scene.class(*node) != Some("window") {
            continue;
        }
        if key == "resize_edges"
            && let TreeValue::ListText(named) = value
        {
            edges.retain(|(held, _)| held != node);
            edges.push((*node, named.clone()));
        } else if timing.is_none() && matches!(key.as_str(), "x" | "y" | "width" | "height") {
            let named = edges
                .iter()
                .find(|(held, _)| held == node)
                .map(|(_, named)| named.clone())
                .or_else(|| match scene.value(*node, "resize_edges") {
                    Some(TreeValue::ListText(named)) => Some(named.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            nodes.retain(|(written, _)| written != node);
            nodes.push((*node, named));
        }
    }
    nodes
}
