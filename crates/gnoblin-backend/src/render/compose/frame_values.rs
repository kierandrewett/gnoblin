//! What a frame hook writes for the frame about to be composed: a node's `mesh`, drawn in that frame.
//!
//! A frame hook (`gnoblin-wayland`'s `plugin_hooks`) runs on the compositor thread before an output's frame is composed.
//! Through a [`FrameWriter`] it reads where a node is ([`FrameWriter::rect`]) and sets the node's `mesh` for the frame
//! ([`FrameWriter::set_mesh`]). A write is checked when it is made, as a transaction's `set` of `mesh` is
//! ([`frame_mesh`]), and held until every hook of the output has returned: the writes of a hook that panicked are
//! forgotten ([`FrameWriter::forget_since`]). [`Composer::apply_frame_values`] then puts them in the scene, and their damage
//! in the frame being composed, so the frame draws them.
//!
//! # A frame value is the compositor's
//!
//! A frame value never reaches the tree: the plugin's mirror keeps the `mesh` a transaction last set, as it keeps the
//! target of a timed `set` while the compositor plays it. The scene shows the frame value from the frame its hook writes
//! it until a frame of the same output whose hooks no longer write it. That frame shows the tree's value again, and a
//! transaction that set the node's `mesh` in between is the tree's value from then on. So the tree stays the one record of
//! what a node is, a hook that stops (its plugin turned off, reloaded or crashed) leaves nothing behind, and a value
//! written every frame costs no batch, no reply and no turn of the plugin thread. The price is that a reader of the
//! tree does not see the mesh on screen, which is what a reader of a playing animation sees too.
//!
//! # Damage
//!
//! The scene's damage of an iteration is taken before any output is composed ([`Composer::begin_frame_reading`]). The
//! damage a frame value makes is taken again when the hooks of an output return: the part on that output joins the
//! frame being composed, and the rest waits for the next iteration, as the damage of an output nobody asked for does.

use super::*;

use gnoblin_render::OutputDamage;
use gnoblin_render::transaction::{Code, MAX_OPS, frame_mesh};

/// The frame values of the composer: the hooks' writes of the output being composed, and the nodes a frame value shows
/// on.
#[derive(Debug, Default)]
pub(super) struct FrameValues {
    /// The writes of the hooks running now, in the order they were made.
    staged: Vec<(NodeId, Option<Mesh>)>,
    /// Each node a frame value shows on.
    held: BTreeMap<NodeId, Held>,
    /// The damage frame values made on outputs other than the one being composed, which joins the next iteration.
    later: Damage,
}

/// A node a frame value shows on.
#[derive(Debug)]
struct Held {
    /// The output whose hooks wrote it last: a frame of that output in which they do not write it ends it.
    output: OutputId,
    /// The mesh the frame value put in the scene.
    shown: Option<Mesh>,
    /// The tree's mesh, which the scene shows again when the frame value ends.
    tree: Option<Mesh>,
    /// Whether a hook of `output` wrote it in the frame being composed.
    written: bool,
}

/// Where the frame hooks of the output about to be composed read nodes and write their frame values. It lives for the
/// hooks' calls: [`Composer::apply_frame_values`] applies what they wrote.
pub struct FrameWriter<'a> {
    scene: &'a Scene,
    classes: &'a dyn ClassInfo,
    staged: &'a mut Vec<(NodeId, Option<Mesh>)>,
}

impl std::fmt::Debug for FrameWriter<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FrameWriter")
            .field("staged", &self.staged.len())
            .finish_non_exhaustive()
    }
}

impl FrameWriter<'_> {
    /// Sets `node`'s `mesh` for the frame about to be composed, from its list (`[columns, rows, dx, dy, ...]`, the tree
    /// value's form); the empty list draws the node flat. A later write to the same node in the frame wins.
    ///
    /// # Errors
    ///
    /// The refusal a transaction's `set` of the same value would draw ([`frame_mesh`]), or `too-large` past [`MAX_OPS`]
    /// writes in one frame. A refused write changes nothing.
    pub fn set_mesh(&mut self, node: NodeId, values: &[f64]) -> Result<(), Code> {
        if self.staged.len() >= MAX_OPS {
            return Err(Code::TooLarge);
        }
        let mesh = frame_mesh(self.scene, self.classes, node, values)?;
        self.staged.push((node, mesh));
        Ok(())
    }

    /// `node`'s `x`, `y`, `width` and `height` as the frame about to be composed draws them: after this frame's
    /// transactions, part way through a timed move or resize. The place is the node's rectangle moved by its offset, so a
    /// window (placed by its offset) and a screen (placed by its rectangle) both read where the tree says they are. `None`
    /// for a node the scene does not hold.
    #[must_use]
    pub fn rect(&self, node: NodeId) -> Option<[f64; 4]> {
        let bounds = self.scene.bounds(node)?;
        let offset = |property| match self.scene.property(node, property) {
            Ok(PropertyValue::Number(value)) => Some(f64::from(value)),
            _ => None,
        };
        Some([
            f64::from(bounds.x) + offset(VisualProperty::OffsetX)?,
            f64::from(bounds.y) + offset(VisualProperty::OffsetY)?,
            f64::from(bounds.width),
            f64::from(bounds.height),
        ])
    }

    /// The point [`FrameWriter::forget_since`] goes back to.
    #[must_use]
    pub fn mark(&self) -> usize {
        self.staged.len()
    }

    /// Forgets the writes made since `mark`: those of a hook that panicked.
    pub fn forget_since(&mut self, mark: usize) {
        self.staged.truncate(mark);
    }
}

impl Composer {
    /// The writer of the frame hooks of the output about to be composed. What they write waits for
    /// [`Composer::apply_frame_values`].
    pub fn frame_writer(&mut self) -> FrameWriter<'_> {
        self.frame_values.staged.clear();
        FrameWriter {
            scene: &self.scene,
            classes: self.schema.classes(),
            staged: &mut self.frame_values.staged,
        }
    }

    /// Applies what the frame hooks of `output` wrote through [`Composer::frame_writer`], before the output's frame is
    /// composed: each value is put in the scene, a value they wrote in an earlier frame of `output` and not in this one
    /// gives way to the tree's, and the damage on `output` joins this frame. Answers whether damage was left on other
    /// outputs, which the next iteration draws: the caller wakes the loop for it.
    pub fn apply_frame_values(&mut self, output: OutputId) -> bool {
        let values = &mut self.frame_values;
        if values.staged.is_empty() && !values.held.values().any(|held| held.output == output) {
            return false;
        }
        let scene = &mut self.scene;
        for (node, mesh) in values.staged.drain(..) {
            let tree = scene.mesh(node).cloned();
            let held = values.held.entry(node).or_insert_with(|| Held {
                output,
                shown: tree.clone(),
                tree: tree.clone(),
                written: false,
            });
            // A transaction set the node's mesh since a hook last wrote one: that is the tree's value now.
            if held.shown != tree {
                held.tree = tree;
            }
            held.output = output;
            held.written = true;
            held.shown = mesh.clone();
            // The scene refuses only a node that is gone, which leaves nothing to show the value on.
            if scene.set_mesh(node, mesh).is_err() {
                values.held.remove(&node);
            }
        }
        values.held.retain(|node, held| {
            if held.output != output || std::mem::take(&mut held.written) {
                return true;
            }
            // No hook of the output wrote it this frame: the tree's value shows again, unless a transaction already
            // put it there.
            if scene.mesh(*node) == held.shown.as_ref() {
                let _ = scene.set_mesh(*node, held.tree.take());
            }
            false
        });
        self.note_first_bends();
        self.take_frame_value_damage(output)
    }

    /// Takes the damage the frame values made: the part on `output` joins the frame being composed, the rest the next
    /// iteration's. Answers whether there was any of the rest.
    fn take_frame_value_damage(&mut self, output: OutputId) -> bool {
        let made = self.scene.take_damage();
        let (now, later): (Vec<OutputDamage>, Vec<OutputDamage>) =
            made.outputs.into_iter().partition(|damage| damage.output == output);
        let (outputs, limit) = (self.scene.outputs(), self.scene.damage_rect_limit());
        if !now.is_empty() {
            self.damage
                .get_or_insert_with(Damage::default)
                .absorb(Damage { outputs: now }, outputs, limit);
        }
        let left = !later.is_empty();
        self.frame_values
            .later
            .absorb(Damage { outputs: later }, outputs, limit);
        left
    }

    /// The damage frame values left on outputs other than the one composed, for the next iteration.
    pub(super) fn take_frame_value_later(&mut self) -> Damage {
        std::mem::take(&mut self.frame_values.later)
    }

    /// Ends the frame values `output`'s hooks wrote, for an output that is gone: the tree's values show again.
    pub(super) fn end_frame_values(&mut self, output: OutputId) {
        let scene = &mut self.scene;
        self.frame_values.held.retain(|node, held| {
            if held.output != output {
                return true;
            }
            if scene.mesh(*node) == held.shown.as_ref() {
                let _ = scene.set_mesh(*node, held.tree.take());
            }
            false
        });
    }
}
