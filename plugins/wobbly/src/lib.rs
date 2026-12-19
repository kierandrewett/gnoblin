//! Bundled plugin `wobbly`: windows wobble like jelly when they are moved, resized or opened.
//!
//! Each window is a grid of points tied by springs (`jelly.rs`); the window's `mesh` is the grid's offsets, so the window's
//! content, titlebar, shadow and border bend as one sheet. The springs step in a frame hook, on the compositor thread, just
//! before each frame is composed: the hook reads where each window is in that frame, jolts the grid of one that moved or
//! changed size, steps the springs and sets the mesh of each wobbling window on that frame's output. So the bend is the
//! one for the frame it is drawn in, and a wobble costs no transaction and no turn of the plugin thread. A window at rest
//! gets no mesh, and is drawn as a plain rectangle again.
//!
//! The springs step by whole refresh periods, so the frames of several outputs in one period step them once and the time a
//! compose starts at does not jitter the step; an output that states no period steps by the time since the last step. An
//! output keeps drawing frames only while a wobbling window is on it. Each frame costs the hook one lookup of each window's
//! place, wobbling or not.
//!
//! ```kdl
//! wobbly {
//!     friction 3   // 0.1 (wobbles long) to 10 (barely), default 3
//!     spring 5     // 0.5 (soft) to 20 (stiff), default 5
//! }
//! ```
//!
//! A drag lags the side of the window away from the pointer. A window moved while no pointer button is held (a window placed as it
//! opens, a snap, a slide to another workspace) is not flung: it opens, and the springs start from where it stands. The software
//! renderer draws windows flat and names `mesh: unsupported-by-renderer` in their `skipped` list. Reduced motion is not wobbled: the
//! plugin sets no mesh.
//!
//! To learn from: a frame hook that animates nodes by setting their `mesh` for each frame (`FrameInfo::writer`), and a
//! plugin thread that tells the hook what it learns through a channel the hook drains, so the hook never waits for it.
//!
//! Turn it off with `wobbly false` in `config.kdl`.

mod jelly;
mod settings;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin::config::Block;
use gnoblin::hooks::{FrameInfo, FrameWriter, InputKind, Verdict};
use gnoblin::tree::{Client as Window, Node, NodeId, Value};
use gnoblin::{Gnoblin, Host};

use jelly::{Feel, Jelly};

/// The shortest step of the springs on an output that states no refresh period: a second output's frame sooner than this
/// steps nothing.
const MIN_STEP_NS: u64 = 4_000_000;

/// The evdev code of the first pointer button (`BTN_LEFT`); the codes after it are the other buttons.
const BUTTON_BASE: u32 = 0x110;

/// What the plugin thread tells the frame hook. The hook takes each at its next frame.
enum Note {
    /// The plugin's block was read.
    Feel(Feel),
    /// A window to follow; `opened` when it has just opened, and springs out.
    Window { id: u64, opened: bool },
    /// A window closed.
    Closed(u64),
    /// Where the pointer holds the window, from 0 to 1 across it: the side away from it lags a move.
    Grab { id: u64, at: (f64, f64) },
    /// The screen node of each output, by its connector name.
    Screens(Vec<(String, u64)>),
}

/// One window the frame hook follows.
struct Tracked {
    /// Where the window was in the last frame: `x, y, width, height`. `None` until the hook first sees it.
    rect: Option<[f64; 4]>,
    jelly: Jelly,
    /// Whether it wobbles now.
    moving: bool,
    /// Whether it has just opened and springs out from its first frame.
    opened: bool,
    /// Where the pointer last held it, from 0 to 1 across it: the middle of its top edge until the plugin thread says.
    grab: (f64, f64),
}

/// The springs of every window, the frame hook's own: only the hook locks them, on the compositor thread.
struct Springs {
    notes: Receiver<Note>,
    feel: Feel,
    windows: HashMap<u64, Tracked>,
    /// The screen node of each output, by its connector name.
    screens: HashMap<String, u64>,
    /// The time the springs last stepped to, while a window wobbles.
    last_ns: Option<u64>,
    /// Whether a pointer button is held in this frame: a window moves under a drag only while one is.
    dragging: bool,
    /// The mesh being written, kept so a frame allocates nothing.
    mesh: Vec<f64>,
}

/// What the frame hook reads and writes in a frame: the hook's [`FrameWriter`].
trait Frame {
    /// The window's `x, y, width, height` in this frame, or `None` when it is gone.
    fn rect(&self, id: u64) -> Option<[f64; 4]>;
    /// Sets the window's mesh for this frame.
    fn set_mesh(&self, id: u64, mesh: &[f64]);
}

impl Frame for FrameWriter<'_> {
    fn rect(&self, id: u64) -> Option<[f64; 4]> {
        let rect = FrameWriter::rect(self, NodeId(id)).ok()?;
        Some([rect.x, rect.y, rect.width, rect.height])
    }

    fn set_mesh(&self, id: u64, mesh: &[f64]) {
        // The window went between the read and the write: the next frame forgets it.
        let _ = FrameWriter::set_mesh(self, NodeId(id), mesh);
    }
}

impl Springs {
    fn new(notes: Receiver<Note>) -> Self {
        Self {
            notes,
            feel: Feel::default(),
            windows: HashMap::new(),
            screens: HashMap::new(),
            last_ns: None,
            dragging: false,
            mesh: Vec::new(),
        }
    }

    /// Takes what the plugin thread said since the last frame.
    fn take_notes(&mut self) {
        while let Ok(note) = self.notes.try_recv() {
            match note {
                Note::Feel(feel) => self.feel = feel,
                Note::Window { id, opened } => {
                    self.windows.insert(
                        id,
                        Tracked {
                            rect: None,
                            jelly: Jelly::new(1.0, 1.0),
                            moving: false,
                            opened,
                            grab: (0.5, 0.0),
                        },
                    );
                }
                Note::Closed(id) => {
                    self.windows.remove(&id);
                }
                Note::Grab { id, at } => {
                    if let Some(tracked) = self.windows.get_mut(&id) {
                        tracked.grab = at;
                    }
                }
                Note::Screens(screens) => self.screens = screens.into_iter().collect(),
            }
        }
    }

    /// The time the springs step by at `now_ns`, on an output whose refresh period is `refresh_ns` (zero when unknown): the
    /// whole periods since the last step, which a second output composed in the same period finds none of, or where no period
    /// is known the time since the last step once it is at least `MIN_STEP_NS`. Zero when nothing wobbled before.
    fn advance(&mut self, now_ns: u64, refresh_ns: u64) -> f64 {
        let Some(last) = self.last_ns else {
            self.last_ns = Some(now_ns);
            return 0.0;
        };
        let elapsed = now_ns.saturating_sub(last);
        let step = match (elapsed + refresh_ns / 2).checked_div(refresh_ns) {
            Some(periods) => periods * refresh_ns,
            None if elapsed >= MIN_STEP_NS => elapsed,
            None => 0,
        };
        self.last_ns = Some(last + step);
        step as f64 / 1e9
    }

    /// One frame of an output at `now_ns`: each window that moved, changed size or opened since the last frame is jolted,
    /// the springs step ([`Springs::advance`]) and each wobbling window on the output gets its mesh for the frame. `output`
    /// is the output's place (`None` when unknown: every window counts as on it). Answers whether a window wobbles on the
    /// output, so its next frame is drawn too.
    fn frame(&mut self, frame: &impl Frame, output: Option<[f64; 4]>, time: (u64, u64), reduced: bool) -> bool {
        self.take_notes();
        let seconds = self.advance(time.0, time.1);
        let (feel, mesh, dragging) = (self.feel, &mut self.mesh, self.dragging);
        let (mut wobbling, mut here) = (false, false);
        self.windows.retain(|id, tracked| {
            let Some(rect) = frame.rect(*id) else {
                return false;
            };
            match tracked.rect.replace(rect) {
                None => {
                    tracked.jelly = Jelly::new(rect[2], rect[3]);
                    if std::mem::take(&mut tracked.opened) && !reduced {
                        tracked.jelly.opened();
                        tracked.moving = true;
                    }
                }
                Some(old) if old != rect => changed(tracked, old, rect, reduced, dragging),
                Some(_) => {}
            }
            if tracked.moving && seconds > 0.0 {
                tracked.moving = tracked.jelly.step(seconds, feel);
            }
            if tracked.moving && output.is_none_or(|output| overlaps(rect, tracked.jelly.reach(), output)) {
                tracked.jelly.mesh_into(mesh);
                frame.set_mesh(*id, mesh);
                here = true;
            }
            wobbling |= tracked.moving;
            true
        });
        if !wobbling {
            self.last_ns = None;
        }
        here
    }
}

/// Whether a window at `rect`, drawn up to `reach` pixels past it, shows on an output at `output`.
fn overlaps(rect: [f64; 4], reach: f64, output: [f64; 4]) -> bool {
    rect[0] - reach < output[0] + output[2]
        && output[0] < rect[0] + rect[2] + reach
        && rect[1] - reach < output[1] + output[3]
        && output[1] < rect[1] + rect[3] + reach
}

/// The window's rectangle changed since the last frame: a drag lags the side away from the pointer, a resize stretches from
/// the top-left, and a window moved while no pointer button is held stands where it was put. With reduced motion the window is
/// left flat.
fn changed(tracked: &mut Tracked, old: [f64; 4], rect: [f64; 4], reduced: bool, dragging: bool) {
    if reduced {
        tracked.jelly = Jelly::new(rect[2], rect[3]);
        tracked.moving = false;
        return;
    }
    let (dw, dh) = (rect[2] - old[2], rect[3] - old[3]);
    let (dx, dy) = (rect[0] - old[0], rect[1] - old[1]);
    if dw != 0.0 || dh != 0.0 {
        tracked.jelly.resized(dw, dh);
    } else if dragging {
        tracked.jelly.moved(dx, dy, tracked.grab);
    } else {
        // Nothing drags it: the window stands where it was put.
        return;
    }
    tracked.moving = true;
}

/// What the plugin thread keeps: the way to the frame hook, whether the user asked for reduced motion, and the screens
/// it last told the hook of.
#[derive(Clone)]
struct Shared {
    notes: Sender<Note>,
    reduced: Arc<AtomicBool>,
    screens: Arc<Mutex<Vec<(String, u64)>>>,
}

impl Shared {
    /// Tells the frame hook `note`. A send fails only once the hook is gone with this generation.
    fn tell(&self, note: Note) {
        let _ = self.notes.send(note);
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let (notes, taken) = channel();
    let shared = Shared {
        notes,
        reduced: Arc::default(),
        screens: Arc::default(),
    };
    configure(g, &shared, &g.config()?);
    let config = shared.clone();
    g.on_config(move |g, block| configure(g, &config, block))?;

    let host = g.host();
    note_seat(host, &shared);
    for window in host.windows().unwrap_or_default() {
        shared.tell(Note::Window {
            id: window.id().0,
            opened: false,
        });
    }

    // A host subscription lasts for the life of this generation: dropping it does not unsubscribe.
    let opened = shared.clone();
    host.on_client_created(move |host, window| {
        note_seat(host, &opened);
        opened.tell(Note::Window {
            id: window.id().0,
            opened: true,
        });
    })?;
    let closed = shared.clone();
    host.on_client_destroyed(move |_, window| closed.tell(Note::Closed(window.id().0)))?;
    // The frame hook sees a move in the frame that draws it; the plugin thread hears of it after, and tells the hook where
    // the pointer holds the window for the moves that follow.
    for property in ["x", "y", "width", "height"] {
        let moved = shared.clone();
        host.on_window_property_changed(property, move |host, window, _: &Value| {
            changed_on_thread(host, &moved, window)
        })?;
    }

    // A drag holds a pointer button, which a window placed as it opens does not: the filter only watches, so every event goes on.
    let buttons = Arc::new(AtomicU32::new(0));
    let watching = Arc::clone(&buttons);
    host.input_filter(0, move |event, _| {
        if event.kind == InputKind::PointerButton
            && let Some(bit) = event.code.checked_sub(BUTTON_BASE).filter(|bit| *bit < u32::BITS)
        {
            if event.state == 1 {
                watching.fetch_or(1 << bit, Ordering::AcqRel);
            } else {
                watching.fetch_and(!(1 << bit), Ordering::AcqRel);
            }
        }
        Verdict::Pass
    })?;

    let springs = Mutex::new(Springs::new(taken));
    let reduced = Arc::clone(&shared.reduced);
    host.frame_hook(None, move |frame: &FrameInfo<'_>| {
        // Only a frame about to be composed has a writer.
        let Some(writer) = frame.writer else {
            return false;
        };
        let mut springs = springs.lock().unwrap_or_else(PoisonError::into_inner);
        springs.dragging = buttons.load(Ordering::Acquire) != 0;
        let output = springs
            .screens
            .get(frame.name)
            .and_then(|screen| Frame::rect(&writer, *screen));
        springs.frame(
            &writer,
            output,
            (frame.time_ns, frame.refresh_ns),
            reduced.load(Ordering::Acquire),
        )
    })?;
    g.log("wobbly: windows wobble when they move, resize or open");
    Ok(())
}

/// Reads the plugin's block into the feel of the wobble; each mistake is reported with its place.
fn configure(g: &Gnoblin, shared: &Shared, block: &Block) {
    let (feel, problems) = settings::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    shared.tell(Note::Feel(feel));
}

fn rect_of(window: &Window) -> Option<[f64; 4]> {
    let rect = window.geometry().ok()?;
    Some([rect.x, rect.y, rect.width, rect.height])
}

/// A window's place or size changed in the tree: the hook is told where the pointer holds it.
fn changed_on_thread(host: &Host, shared: &Shared, window: &Window) {
    note_seat(host, shared);
    let Some(rect) = rect_of(window) else { return };
    shared.tell(Note::Grab {
        id: window.id().0,
        at: grab(host, rect),
    });
}

/// The seat: where the pointer is and whether the user asked for reduced motion.
fn seat(host: &Host) -> Option<Node> {
    host.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|node| node.class_name().is_ok_and(|class| class == "seat"))
}

/// Tells the frame hook whether the user asked for reduced motion, and which screen node is each output's when that changed.
fn note_seat(host: &Host, shared: &Shared) {
    let reduced = seat(host).is_some_and(|seat| seat.get_bool("reduced_motion").unwrap_or(false));
    shared.reduced.store(reduced, Ordering::Release);
    let screens: Vec<(String, u64)> = host
        .root()
        .and_then(|root| root.children())
        .unwrap_or_default()
        .into_iter()
        .filter(|node| node.class_name().is_ok_and(|class| class == "screen"))
        .filter_map(|node| Some((node.get_text("connector").ok()?, node.id().0)))
        .collect();
    let mut told = shared.screens.lock().unwrap_or_else(PoisonError::into_inner);
    if *told != screens {
        told.clone_from(&screens);
        shared.tell(Note::Screens(screens));
    }
}

/// Where the pointer holds a window of `rect`, from 0 to 1 across it; the middle of its top edge when the pointer is not on it.
fn grab(host: &Host, rect: [f64; 4]) -> (f64, f64) {
    let pointer = seat(host).and_then(|seat| Some((seat.get_f64("pointer_x").ok()?, seat.get_f64("pointer_y").ok()?)));
    match pointer {
        Some((x, y)) if rect[2] > 0.0 && rect[3] > 0.0 => (
            ((x - rect[0]) / rect[2]).clamp(0.0, 1.0),
            ((y - rect[1]) / rect[3]).clamp(0.0, 1.0),
        ),
        _ => (0.5, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// A frame: the windows' rectangles, and the meshes set in it.
    #[derive(Default)]
    struct Fake {
        rects: HashMap<u64, [f64; 4]>,
        set: RefCell<Vec<(u64, Vec<f64>)>>,
    }

    impl Frame for Fake {
        fn rect(&self, id: u64) -> Option<[f64; 4]> {
            self.rects.get(&id).copied()
        }

        fn set_mesh(&self, id: u64, mesh: &[f64]) {
            self.set.borrow_mut().push((id, mesh.to_vec()));
        }
    }

    const FRAME_NS: u64 = 16_666_667;

    fn springs_with(id: u64, opened: bool) -> (Springs, Sender<Note>) {
        let (notes, taken) = channel();
        notes.send(Note::Window { id, opened }).unwrap();
        let mut springs = Springs::new(taken);
        springs.dragging = true;
        (springs, notes)
    }

    #[test]
    fn a_move_bends_the_window_in_the_frame_that_draws_it() {
        let (mut springs, _notes) = springs_with(7, false);
        let mut frame = Fake::default();
        frame.rects.insert(7, [100.0, 100.0, 400.0, 300.0]);
        assert!(
            !springs.frame(&frame, None, (0, FRAME_NS), false),
            "a window first seen is at rest"
        );
        assert!(frame.set.borrow().is_empty());
        frame.rects.insert(7, [160.0, 100.0, 400.0, 300.0]);
        assert!(
            springs.frame(&frame, None, (FRAME_NS, FRAME_NS), false),
            "the moved window wobbles"
        );
        let set = frame.set.borrow();
        let [(id, mesh)] = set.as_slice() else {
            panic!("one mesh in the frame of the move: {set:?}")
        };
        assert_eq!(*id, 7);
        assert!(
            mesh[2..].iter().any(|offset| *offset < -20.0),
            "the far side lags the move in this same frame"
        );
    }

    #[test]
    fn a_wobble_ends_with_no_mesh_and_asks_for_no_more_frames() {
        let (mut springs, _notes) = springs_with(7, false);
        let mut frame = Fake::default();
        frame.rects.insert(7, [0.0, 0.0, 400.0, 300.0]);
        springs.frame(&frame, None, (0, FRAME_NS), false);
        frame.rects.insert(7, [60.0, 0.0, 400.0, 300.0]);
        let mut now = 0;
        let mut frames = 0;
        loop {
            now += FRAME_NS;
            frame.set.borrow_mut().clear();
            if !springs.frame(&frame, None, (now, FRAME_NS), false) {
                break;
            }
            frames += 1;
            assert!(frames < 60 * 10, "a wobble dies away within ten seconds");
        }
        assert!(
            frame.set.borrow().is_empty(),
            "the frame at rest sets no mesh: the window is drawn flat"
        );
        assert!(springs.last_ns.is_none());
    }

    #[test]
    fn reduced_motion_sets_no_mesh() {
        let (mut springs, _notes) = springs_with(7, true);
        let mut frame = Fake::default();
        frame.rects.insert(7, [0.0, 0.0, 400.0, 300.0]);
        assert!(
            !springs.frame(&frame, None, (0, FRAME_NS), true),
            "an open under reduced motion does not spring"
        );
        frame.rects.insert(7, [60.0, 0.0, 400.0, 300.0]);
        assert!(
            !springs.frame(&frame, None, (FRAME_NS, FRAME_NS), true),
            "nor does a move"
        );
        assert!(frame.set.borrow().is_empty());
    }

    #[test]
    fn an_open_springs_out_from_its_first_frame_and_a_closed_window_is_forgotten() {
        let (mut springs, notes) = springs_with(7, true);
        let mut frame = Fake::default();
        frame.rects.insert(7, [0.0, 0.0, 400.0, 300.0]);
        assert!(springs.frame(&frame, None, (0, FRAME_NS), false));
        assert_eq!(
            frame.set.borrow().len(),
            1,
            "the first frame shows the window smaller than it is"
        );
        notes.send(Note::Closed(7)).unwrap();
        frame.set.borrow_mut().clear();
        assert!(!springs.frame(&frame, None, (FRAME_NS, FRAME_NS), false));
        assert!(frame.set.borrow().is_empty());
    }

    #[test]
    fn outputs_composed_in_one_period_step_once_and_one_without_the_window_draws_nothing() {
        let (mut springs, notes) = springs_with(7, false);
        notes
            .send(Note::Screens(vec![("A".to_owned(), 1), ("B".to_owned(), 2)]))
            .unwrap();
        let mut frame = Fake::default();
        frame.rects.insert(7, [0.0, 0.0, 400.0, 300.0]);
        let (a, b) = (Some([0.0, 0.0, 1000.0, 800.0]), Some([5000.0, 0.0, 1000.0, 800.0]));
        springs.frame(&frame, a, (0, FRAME_NS), false);
        frame.rects.insert(7, [60.0, 0.0, 400.0, 300.0]);
        assert!(springs.frame(&frame, a, (FRAME_NS, FRAME_NS), false));
        assert!(springs.frame(&frame, a, (2 * FRAME_NS, FRAME_NS), false));
        let stepped = frame.set.borrow().last().cloned().expect("a mesh");
        // The second output, a few milliseconds later in the same period: no step, and the window is not on it.
        frame.set.borrow_mut().clear();
        assert!(!springs.frame(&frame, b, (2 * FRAME_NS + 3_000_000, FRAME_NS), false));
        assert!(frame.set.borrow().is_empty(), "no mesh for a window on another output");
        // The first output again in the same period draws the same mesh.
        assert!(springs.frame(&frame, a, (2 * FRAME_NS + 4_000_000, FRAME_NS), false));
        assert_eq!(
            frame.set.borrow().last(),
            Some(&stepped),
            "one step a period, whichever output asks"
        );
    }

    #[test]
    fn an_output_with_no_period_steps_by_the_time_since_the_last_step() {
        let (mut springs, _notes) = springs_with(7, false);
        let mut frame = Fake::default();
        frame.rects.insert(7, [0.0, 0.0, 400.0, 300.0]);
        springs.frame(&frame, None, (0, 0), false);
        frame.rects.insert(7, [60.0, 0.0, 400.0, 300.0]);
        assert!(springs.frame(&frame, None, (1_000_000, 0), false));
        assert_eq!(
            springs.advance(2_000_000, 0),
            0.0,
            "sooner than the shortest step: none"
        );
        assert!((springs.advance(9_000_000, 0) - 0.008).abs() < 1e-9);
    }

    #[test]
    fn a_move_with_no_button_held_is_not_flung() {
        let (mut springs, _notes) = springs_with(7, false);
        springs.dragging = false;
        let mut frame = Fake::default();
        frame.rects.insert(7, [0.0, 0.0, 400.0, 300.0]);
        springs.frame(&frame, None, (0, FRAME_NS), false);
        frame.rects.insert(7, [300.0, 200.0, 400.0, 300.0]);
        assert!(
            !springs.frame(&frame, None, (FRAME_NS, FRAME_NS), false),
            "a placed window stands"
        );
        assert!(frame.set.borrow().is_empty());
    }
}
