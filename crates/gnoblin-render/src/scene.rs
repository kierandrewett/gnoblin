//! The scene graph: nodes, their transforms, projected bounds, hit testing and
//! damage.
//!
//! A node draws something the caller owns: a toplevel, a layer surface, the
//! cursor, an overlay. The scene owns what the renderer needs and nothing else:
//! parentage, paint order inside a parent, a local rectangle, a visual
//! transform, an effect chain, and whether the node is a 3D space with a camera.
//!
//! # Coordinates and the 2D subset
//!
//! A node's `bounds` are a rectangle in its own local space (usually
//! `0, 0, width, height`), and its transform places that rectangle in its
//! parent's space. The scene composes the chain from a node up to the root, so a
//! descendant's damage follows every ancestor's scale, rotation and offset
//! instead of the rectangle it was born with.
//!
//! Every transform is a 3D offset, rotation and scale, and every node is placed
//! by a 4x4 matrix. A flat scene is the orthographic case at depth zero. Only a
//! non-finite or non-invertible transform is refused, with the named
//! `unsupported-3d` error, never clamped: a silently repaired matrix would draw
//! the wrong frame while looking successful.
//!
//! # Damage
//!
//! Every mutation records the projected pixel bounds of the node and its
//! descendants before and after the change, so a move damages where the node was
//! and where it is now, and a removal damages the whole subtree it took away.
//! Ancestors are marked dirty because their composed bounds are stale, but they
//! do not add damage rectangles: their own pixels did not move.
//!
//! `take_damage` clips the accumulated rectangles to each output, merges
//! rectangles whose union costs no extra pixels, and degrades an output to full
//! damage when more than [`Scene::damage_rect_limit`] rectangles remain. A node
//! under a perspective camera degrades its outputs to full damage directly,
//! because a projected bound under perspective is not the node's rectangle.
//!
//! # What changed of a node itself
//!
//! Beside the dirty set, the scene records what changed of each node itself ([`OwnChange`]): its own placement alone,
//! or anything else of it. A node that only moved with an ancestor is dirty but changed nothing of its own, so a picture
//! of a subtree seen from its root, which is what a View draws, reads [`Scene::take_own_changes`] to know it still holds
//! after the subtree's root, the View or an ancestor of either moved.
//!
//! # Hit testing
//!
//! [`Scene::hit_test`] walks the paint order from the topmost node down, mapping
//! the point into each node's local space with the inverse of the same transform
//! chain rendering uses. It is therefore impossible for a point to hit a node
//! whose rendered pixels are elsewhere.
//!
//! # Flags
//!
//! - `visible` (default on): a hidden node and its subtree are neither hit nor
//!   drawn. [`Scene::set_visible`] damages where the subtree was.
//! - `clip` (default off): a point outside a clipping node's rectangle cannot hit
//!   one of its descendants, however the descendant is transformed.
//!   [`Scene::set_clip`] damages the subtree.
//! - `input` (default on): [`Scene::hit_test`] skips a node whose input is unset,
//!   but still tests its children, so the node passes hits through to what is under
//!   it. [`Scene::set_input`] causes no damage, because nothing is drawn differently.
//! - `behind` (default off): a renderer paints a node's own content and then its
//!   children in order; a child with `behind` set is painted before its parent's own
//!   content instead, so it shows through where the parent is transparent. It is how
//!   a `wl_subsurface` placed below its parent is drawn. [`Scene::set_behind`]
//!   damages the subtree, because the pixels it shows change.
//!
//! # Opacity
//!
//! A node's opacity is clamped to `0..=1`, so an out-of-range write is repaired
//! rather than refused. NaN is still refused. [`Scene::composed_opacity`] is the
//! product of every opacity from the node up to the root.
//!
//! # Refusals
//!
//! Every refusal is a [`SceneError`] and leaves the scene untouched:
//!
//! - `NonFinite { field }`: a value is NaN or infinite.
//! - `NotInvertible { field }`: a transform collapses to zero scale.
//! - `OutOfBounds { field }`: a coordinate or rectangle edge lies beyond
//!   `BOUND` (2^20), so the renderer could overflow.
//! - `Cycle { node, parent }`: a move would put a node under itself or one of its
//!   descendants. [`Scene::reparent`] moves a live node and its subtree.
//! - `UnknownNode` and `UnknownParent`: the named id is not in the scene.
//! - `DuplicateNode`: an insert reuses a live id.
//!

use std::collections::{BTreeMap, BTreeSet};

use gnoblin_animation::{PropertyError, PropertyValue, VisualProperty, VisualTransform};
use gnoblin_types::{NodeId, OutputId, PointF, Rect, RectF, Vec3};

use crate::camera::{Camera, CameraError, Projection};
use crate::damage::{Damage, OutputDamage, merge_rects};
use crate::effect::{EffectError, Effects};
use crate::matrix::Mat4;
use crate::mesh::Mesh;
use crate::scene_ids::{Actor, COMPOSITOR_ID_BASE, MAX_DEPTH, MAX_NODES};
use crate::transaction::TreeValue;

/// The class of a window node. The scene keeps no node of this class inside another's subtree ([`SceneError::WindowNested`]).
const WINDOW_CLASS: &str = "window";
/// The class of a node that is a perspective space when its `projection` says so ([`Scene::refresh_space`]).
const CAMERA_CLASS: &str = "camera";

/// The default number of damage rectangles per output.
///
/// Eight is the size at which a frame's rectangle list is still cheaper than a
/// full repaint for a typical 1080p or 4K output, and it bounds the work a
/// renderer has to plan for. A caller with a different budget changes it.
pub const DEFAULT_DAMAGE_RECT_LIMIT: usize = 8;

/// What a node is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum NodeKind {
    /// A node that draws its own content and its children in paint order.
    #[default]
    Visual,
    /// A 3D space: its children are projected through the camera.
    Space(Camera),
}

/// Where a node the plugin made is drawn and picked against the layers of the layer-shell protocol, bottom first: the
/// tree's `band`. `Normal` is where every node is unless the plugin says otherwise: over the `bottom` layer, with the
/// windows, and under the `top` layer. Each other band is drawn just over the layer surfaces of the layer it names,
/// and under those of the next layer up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Band {
    /// Over the `background` layer (a wallpaper) and under the `bottom` layer.
    Background,
    /// Over the `bottom` layer and under the windows.
    Bottom,
    /// With the windows: over the `bottom` layer and under the `top` layer.
    #[default]
    Normal,
    /// Over the `top` layer (a bar) and under the windows' popups and the `overlay` layer.
    Top,
    /// Over the `overlay` layer: under only the popups of the layer surfaces.
    Overlay,
}

impl Band {
    /// Every band, bottom first.
    pub const ALL: [Self; 5] = [Self::Background, Self::Bottom, Self::Normal, Self::Top, Self::Overlay];

    /// The band the tree's `band` text names, or `None` for any other text.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|band| band.name() == name)
    }

    /// The band's name in the tree.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Bottom => "bottom",
            Self::Normal => "normal",
            Self::Top => "top",
            Self::Overlay => "overlay",
        }
    }
}

/// How to create a node.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeSpec {
    /// The parent, or `None` for a root node.
    pub parent: Option<NodeId>,
    /// The local rectangle the node occupies before its transform.
    pub bounds: Rect,
    /// The visual transform.
    pub transform: VisualTransform,
    /// The effect chain, applied in order.
    pub effects: Effects,
    /// Whether the node draws content or projects a space.
    pub kind: NodeKind,
    /// Whether the node and its subtree are drawn and hit. A hidden node is
    /// neither, and neither is anything under it.
    pub visible: bool,
    /// Whether child hits are clipped to this node's rectangle. A point outside
    /// it cannot hit a descendant, however the descendant is transformed.
    pub clip: bool,
    /// Whether the node can be the target of a hit. A node with input unset is
    /// skipped, but its children are still tested.
    pub input: bool,
}

impl NodeSpec {
    /// A plain visual node at the origin with default properties.
    #[must_use]
    pub fn new(bounds: Rect) -> Self {
        Self {
            parent: None,
            bounds,
            transform: VisualTransform::IDENTITY,
            effects: Effects::new(),
            kind: NodeKind::Visual,
            visible: true,
            clip: false,
            input: true,
        }
    }

    /// Validate every value this build must refuse before the node exists.
    fn validate(&self) -> Result<(), SceneError> {
        check_rect_bounds(self.bounds)?;
        validate_transform(&self.transform)?;
        if let NodeKind::Space(camera) = self.kind {
            camera.validate(self.bounds.to_f64())?;
        }
        for pass in self.effects.passes() {
            pass.validate()?;
        }
        Ok(())
    }
}

/// What a node holds of a picture written and not yet taken.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingPixels {
    /// The picture was cleared: the node shows nothing.
    Cleared,
    /// The whole picture (header, damage, rows).
    Picture(std::sync::Arc<Vec<u8>>),
}

/// What [`Scene::take_pixels`] hands over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PixelsUpdate {
    /// Nothing was written to the node's `pixels` since the last call: the picture taken before still stands.
    Unchanged,
    /// The picture was cleared.
    Cleared,
    /// A new picture, whole: the header, the damage rectangles and the rows ([`crate::pixels::decode`] reads it).
    Picture(Vec<u8>),
}

/// What changed of a node itself since the last [`Scene::take_own_changes`], as opposed to what only moved with an
/// ancestor. A picture of a subtree seen from its root, which is what a View draws, changes only when a node below the
/// root changed in either way or the root itself is `Drawn`. `Drawn` outranks `Placed` when both happen between two
/// takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OwnChange {
    /// Only the node's own placement in its parent: its transform's offset, rotation, scale or depth.
    Placed,
    /// Anything else of the node: its rectangle, opacity, tint, corner radius, effects, flags, kind, pixels or children;
    /// its being added, moved to another parent or removed; or a write of the transform it already holds, which is how a
    /// surface commit that keeps its place is told.
    Drawn,
}

/// A node as the scene stores it.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    bounds: Rect,
    transform: VisualTransform,
    effects: Effects,
    kind: NodeKind,
    visible: bool,
    /// Whether the compositor keeps the node and its subtree out of the picture and out of hits for now, whatever `visible`
    /// says. It is not a tree value: the plugin neither reads nor writes it.
    held: bool,
    clip: bool,
    input: bool,
    /// `yield_to_windows`: the node takes a hit only where no window would take it (see [`Scene::hit_test_where`]).
    yields: bool,
    /// A rectangle beyond `bounds` the node also takes hits over, in its local plane.
    hit_extent: Option<Rect>,
    /// A rectangle beyond `bounds` the node also draws pixels over, in its local plane: a window's buffer past its
    /// window geometry (a shadow, a bar the client draws outside the window). It is damaged with the node and is not
    /// hit; the hit extent says where a pointer reaches.
    draw_extent: Option<Rect>,
    /// The grid of moved vertices the node and its subtree are drawn through, over the node's rectangle (the tree key
    /// `mesh`). Its reach is part of what the node draws over, so a change of it damages where the bent node was and is.
    mesh: Option<Mesh>,
    behind: bool,
    /// Whether the node is part of its window's frame: the shape rounded corners, a border and a frame shadow follow
    /// includes the node's rectangle. False for a layer over or under the window that is not.
    framed: bool,
    /// The band the plugin named for the node ([`Band`]); `Normal` unless it named one.
    band: Band,
    owner: Actor,
    parented_by: Option<Actor>,
    class: Option<String>,
    /// Property values the tree has accepted, by schema name. Read by the tree and its snapshot;
    /// the scene draws nothing from them.
    values: BTreeMap<String, TreeValue>,
    /// How many byte values (a `buffer`'s `pixels`) the tree has written to this node. A renderer that keeps a
    /// picture made from the bytes compares it to know the picture is stale.
    content_revision: u64,
    /// A `buffer`'s picture written since the composer last took it ([`Scene::take_pixels`]); `values` holds what the
    /// tree echoes of it. Shared, so the working copy a transaction makes of the scene does not copy every picture.
    pixels: Option<PendingPixels>,
}

impl Node {
    /// The parent, if any.
    #[must_use]
    pub const fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    /// Children in paint order.
    #[must_use]
    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    /// The local rectangle, without the effect padding.
    #[must_use]
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// The visual transform.
    #[must_use]
    pub const fn transform(&self) -> &VisualTransform {
        &self.transform
    }

    /// The effect chain.
    #[must_use]
    pub const fn effects(&self) -> &Effects {
        &self.effects
    }

    /// What the node is.
    #[must_use]
    pub const fn kind(&self) -> NodeKind {
        self.kind
    }

    /// Whether the node and its subtree are drawn and hit: the node is `visible` and the compositor does not hold it.
    #[must_use]
    pub const fn visible(&self) -> bool {
        self.visible && !self.held
    }

    /// Whether child hits are clipped to this node's rectangle.
    #[must_use]
    pub const fn clip(&self) -> bool {
        self.clip
    }

    /// Whether the node can be the target of a hit.
    #[must_use]
    pub const fn input(&self) -> bool {
        self.input
    }

    /// Whether the node gives way to windows (`yield_to_windows`): it takes a hit only where no window would take it.
    #[must_use]
    pub const fn yields_to_windows(&self) -> bool {
        self.yields
    }

    /// Whether the node paints before its parent's own content.
    #[must_use]
    pub const fn behind(&self) -> bool {
        self.behind
    }

    /// Whether the node is part of its window's frame (the default) and so widens the shape the window's rounded
    /// corners, border and frame shadow follow.
    #[must_use]
    pub const fn framed(&self) -> bool {
        self.framed
    }

    /// The band the plugin named for the node itself ([`Scene::drawn_band`] is the one it is drawn in).
    #[must_use]
    pub const fn band(&self) -> Band {
        self.band
    }

    /// The actor that created the node. Only it may destroy the node.
    #[must_use]
    pub const fn owner(&self) -> Actor {
        self.owner
    }

    /// The actor that last gave the node a parent, or `None` while it is unparented.
    /// The plugin may not move a node the compositor parented.
    #[must_use]
    pub const fn parented_by(&self) -> Option<Actor> {
        self.parented_by
    }

    /// The pivot a scale and rotation use, in the node's local space: the point of the node's rectangle that
    /// `pivot_x` and `pivot_y` name as fractions of its width and height, the centre by default.
    fn pivot(&self) -> Vec3 {
        let bounds = self.bounds.to_f64();
        Vec3::new(
            bounds.x + bounds.width * f64::from(self.transform.pivot_x),
            bounds.y + bounds.height * f64::from(self.transform.pivot_y),
            0.0,
        )
    }

    /// The local rectangle expanded by the effect chain's padding.
    fn visual_local(&self) -> RectF {
        let drawn = self.draw_extent.map_or(self.bounds, |extent| extent.union(self.bounds));
        self.effects.expand(drawn.to_f64())
    }

    /// The matrix that places this node's local plane in its parent's plane.
    fn local_matrix(&self) -> Mat4 {
        Mat4::node_local(&self.transform.base, self.pivot())
    }

    /// The matrix a space applies between its own plane and its children.
    fn content_matrix(&self) -> Mat4 {
        match self.kind {
            NodeKind::Visual => Mat4::IDENTITY,
            NodeKind::Space(camera) => camera.content_matrix(self.bounds.to_f64()),
        }
    }
}

/// One node's projected damage bounds, and whether it is drawn flat.
#[derive(Clone, Copy, Debug)]
struct DamageSample {
    /// The projected pixel bounds, or `None` when a corner lies behind the eye.
    rect: Option<Rect>,
    /// Whether the node is drawn without perspective, so its bounds are exact.
    affine: bool,
}

/// A hit-test result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// The node that was hit.
    pub node: NodeId,
    /// The point in that node's local space.
    pub local: PointF,
}

/// A refused scene operation.
#[derive(Clone, Debug, PartialEq)]
pub enum SceneError {
    /// A node with this id already exists.
    DuplicateNode(NodeId),
    /// No such node.
    UnknownNode(NodeId),
    /// A parent was named that does not exist, or the node cannot be its own
    /// parent.
    UnknownParent(NodeId),
    /// A value is NaN or infinite.
    NonFinite {
        /// The value's path.
        field: &'static str,
    },
    /// A transform cannot be inverted, so the scene cannot project through it.
    NotInvertible {
        /// The field that collapsed to zero.
        field: &'static str,
    },
    /// A coordinate lies beyond `BOUND` (2^20), so the renderer could overflow.
    OutOfBounds {
        /// The field that is too large.
        field: &'static str,
    },
    /// A move would put a node under itself or one of its own descendants.
    Cycle {
        /// The node being moved.
        node: NodeId,
        /// The parent it was asked to move under.
        parent: NodeId,
    },
    /// An index is past the end of the sibling list.
    IndexOutOfRange {
        /// The index asked for.
        index: usize,
        /// The number of siblings it was checked against.
        len: usize,
    },
    /// A reorder did not name exactly the current children of its parent.
    NotAPermutation {
        /// The parent whose children were to be reordered, or `None` for the roots.
        parent: Option<NodeId>,
    },
    /// A camera cannot be honoured.
    Camera(CameraError),
    /// A property value was refused.
    Property(PropertyError),
    /// An effect was refused.
    Effect(EffectError),
    /// The actor may not destroy or move this node: it belongs to another actor.
    NotOwner(NodeId),
    /// The scene already holds the maximum number of nodes.
    TooManyNodes,
    /// The node would sit deeper than the maximum depth.
    TooDeep,
    /// The move would put a `window` node inside another window's subtree, or a window's subtree under a window: a node may
    /// have at most one window above it.
    WindowNested {
        /// The window that would sit inside `outer`.
        inner: NodeId,
        /// The window that would contain it.
        outer: NodeId,
    },
}

impl std::fmt::Display for SceneError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateNode(id) => write!(formatter, "node {id} already exists"),
            Self::NotOwner(id) => write!(formatter, "node {id} belongs to another owner"),
            Self::TooManyNodes => write!(formatter, "the scene is full"),
            Self::TooDeep => write!(formatter, "the node would be too deep"),
            Self::WindowNested { inner, outer } => {
                write!(formatter, "window {inner} cannot be inside window {outer}")
            }
            Self::UnknownNode(id) => write!(formatter, "no node {id}"),
            Self::UnknownParent(id) => write!(formatter, "no parent {id}"),
            Self::NonFinite { field } => write!(formatter, "`{field}` is not finite"),
            Self::NotInvertible { field } => write!(formatter, "`{field}` is not invertible (code unsupported-3d)"),
            Self::OutOfBounds { field } => write!(formatter, "`{field}` is beyond the 2^20 bound"),
            Self::Camera(error) => write!(formatter, "{error}"),
            Self::Property(error) => write!(formatter, "{error}"),
            Self::Cycle { node, parent } => write!(formatter, "moving {node} under {parent} would make a cycle"),
            Self::IndexOutOfRange { index, len } => write!(formatter, "index {index} is past the {len} siblings"),
            Self::NotAPermutation { parent: Some(parent) } => {
                write!(formatter, "the order is not a permutation of {parent}'s children")
            }
            Self::NotAPermutation { parent: None } => write!(formatter, "the order is not a permutation of the roots"),
            Self::Effect(error) => write!(formatter, "{error}"),
        }
    }
}

/// Largest magnitude a coordinate may have, in logical pixels, so no value overflows
/// the renderer. Values beyond it are refused, never clamped, so a node cannot land
/// somewhere its caller did not ask for.
pub const BOUND: f64 = 1_048_576.0;

/// Refuse a transform the scene cannot project through.
///
/// A non-finite value is refused, and so is a zero scale: a flattened axis has no
/// inverse, so a matrix built from it would draw nothing sensible.
fn validate_transform(transform: &VisualTransform) -> Result<(), SceneError> {
    if !transform.is_finite() {
        return Err(SceneError::NonFinite { field: "transform" });
    }
    let offset = transform.base.offset;
    for (field, value) in [("offset.x", offset.x), ("offset.y", offset.y), ("offset.z", offset.z)] {
        if value.abs() > BOUND {
            return Err(SceneError::OutOfBounds { field });
        }
    }
    let scale = transform.base.scale;
    for (field, value) in [("scale.x", scale.x), ("scale.y", scale.y), ("scale.z", scale.z)] {
        if value == 0.0 {
            return Err(SceneError::NotInvertible { field });
        }
    }
    Ok(())
}

/// Refuse a node rectangle whose origin or far edge lies beyond [`BOUND`].
fn check_rect_bounds(rect: Rect) -> Result<(), SceneError> {
    let left = f64::from(rect.x);
    let top = f64::from(rect.y);
    let right = left + f64::from(rect.width);
    let bottom = top + f64::from(rect.height);
    for (field, value) in [
        ("bounds.x", left),
        ("bounds.y", top),
        ("bounds.right", right),
        ("bounds.bottom", bottom),
    ] {
        if value.abs() > BOUND {
            return Err(SceneError::OutOfBounds { field });
        }
    }
    Ok(())
}

/// Opacity is group alpha: an out-of-range value is clamped to 0 to 1, not refused.
/// NaN stays NaN, so the finite check in validation still refuses it.
fn clamp_opacity(transform: &mut VisualTransform) {
    transform.opacity = transform.opacity.clamp(0.0, 1.0);
}

impl std::error::Error for SceneError {}

impl From<CameraError> for SceneError {
    fn from(error: CameraError) -> Self {
        Self::Camera(error)
    }
}

impl From<PropertyError> for SceneError {
    fn from(error: PropertyError) -> Self {
        Self::Property(error)
    }
}

impl From<EffectError> for SceneError {
    fn from(error: EffectError) -> Self {
        Self::Effect(error)
    }
}

/// The scene graph for one session.
#[derive(Clone, Debug)]
pub struct Scene {
    nodes: BTreeMap<NodeId, Node>,
    roots: Vec<NodeId>,
    root: Option<NodeId>,
    outputs: BTreeMap<OutputId, Rect>,
    dirty: BTreeSet<NodeId>,
    /// What changed of each node itself since the last [`Scene::take_own_changes`] ([`OwnChange`]).
    own_changes: BTreeMap<NodeId, OwnChange>,
    pending: Vec<Rect>,
    full: BTreeSet<OutputId>,
    damage_rect_limit: usize,
    /// Whether a holder (a plugin) is attached to the tree, so the composer leaves window x and y to it.
    holder_attached: bool,
    /// The name of each seat node, set once when the node is created.
    seat_names: BTreeMap<NodeId, String>,
    /// The nodes whose own band is not [`Band::Normal`], so a scene where the plugin named none answers
    /// [`Scene::drawn_band`] without a walk.
    banded: BTreeSet<NodeId>,
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene {
    /// An empty scene with the default damage budget.
    #[must_use]
    pub fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            roots: Vec::new(),
            root: None,
            outputs: BTreeMap::new(),
            dirty: BTreeSet::new(),
            own_changes: BTreeMap::new(),
            pending: Vec::new(),
            full: BTreeSet::new(),
            damage_rect_limit: DEFAULT_DAMAGE_RECT_LIMIT,
            holder_attached: false,
            seat_names: BTreeMap::new(),
            banded: BTreeSet::new(),
        }
    }

    /// The name of seat node `id`, if it is a seat.
    #[must_use]
    pub fn seat_name(&self, id: NodeId) -> Option<&str> {
        self.seat_names.get(&id).map(String::as_str)
    }

    /// Names seat node `id`.
    pub fn set_seat_name(&mut self, id: NodeId, name: String) {
        self.seat_names.insert(id, name);
    }

    /// Every seat node and its name, in id order.
    pub fn seat_names(&self) -> impl Iterator<Item = (NodeId, &str)> {
        self.seat_names.iter().map(|(id, name)| (*id, name.as_str()))
    }

    /// Whether a holder is attached to the tree: while one is, the composer does not write a window's
    /// x and y, so the holder's placement stands. The window-manager provider places them again when none is.
    #[must_use]
    pub fn holder_attached(&self) -> bool {
        self.holder_attached
    }

    /// Set whether a holder is attached to the tree. Changes no pixels by itself; the composer resyncs
    /// the windows when it next follows placement.
    pub fn set_holder_attached(&mut self, holder_attached: bool) {
        self.holder_attached = holder_attached;
    }

    /// Insert a node as the last child of its parent, or as the last root, so it
    /// paints on top of its siblings. Refuses an id that exists and a parent that does not.
    ///
    /// The new node damages only itself: the pixels it adds were not on screen
    /// before, while a parent's existing pixels do not move. The compositor is the owner.
    pub fn insert(&mut self, id: NodeId, spec: NodeSpec) -> Result<(), SceneError> {
        self.insert_as(Actor::Compositor, id, spec)
    }

    /// [`Scene::insert`] on behalf of `actor`. The plugin may insert only ids below
    /// [`COMPOSITOR_ID_BASE`], and the node it creates is then the plugin's to destroy.
    pub fn insert_as(&mut self, actor: Actor, id: NodeId, spec: NodeSpec) -> Result<(), SceneError> {
        self.insert_checked(actor, id, spec, None)
    }

    /// Insert a node at `index` among its siblings: `0` paints first, below every
    /// other sibling. An index past the end is refused; `len` itself means last.
    pub fn insert_at(&mut self, id: NodeId, spec: NodeSpec, index: usize) -> Result<(), SceneError> {
        self.insert_checked(Actor::Compositor, id, spec, Some(index))
    }

    fn insert_checked(
        &mut self,
        actor: Actor,
        id: NodeId,
        mut spec: NodeSpec,
        index: Option<usize>,
    ) -> Result<(), SceneError> {
        if actor == Actor::Plugin && id.get() >= COMPOSITOR_ID_BASE {
            return Err(SceneError::NotOwner(id));
        }
        if self.nodes.contains_key(&id) {
            return Err(SceneError::DuplicateNode(id));
        }
        clamp_opacity(&mut spec.transform);
        spec.validate()?;
        if self.nodes.len() >= MAX_NODES {
            return Err(SceneError::TooManyNodes);
        }
        if let Some(parent) = spec.parent
            && !self.nodes.contains_key(&parent)
        {
            return Err(SceneError::UnknownParent(parent));
        }
        if spec.parent.is_some_and(|parent| self.depth_of(parent) >= MAX_DEPTH) {
            return Err(SceneError::TooDeep);
        }
        let index = child_index(index, self.siblings_of(spec.parent).len())?;
        let node = Node {
            parent: spec.parent,
            children: Vec::new(),
            bounds: spec.bounds,
            transform: spec.transform,
            effects: spec.effects,
            kind: spec.kind,
            visible: spec.visible,
            clip: spec.clip,
            input: spec.input,
            yields: false,
            hit_extent: None,
            draw_extent: None,
            mesh: None,
            behind: false,
            framed: true,
            held: false,
            band: Band::Normal,
            owner: actor,
            parented_by: spec.parent.map(|_| actor),
            class: None,
            values: BTreeMap::new(),
            content_revision: 0,
            pixels: None,
        };
        self.nodes.insert(id, node);
        self.siblings_mut(spec.parent).insert(index, id);
        let sample = self.sample(id).expect("node was just inserted");
        self.push_sample(sample);
        self.dirty.insert(id);
        self.dirty.extend(self.ancestors(id));
        // The parent's children are not what they were.
        for node in std::iter::once(id).chain(spec.parent) {
            self.own_change(node, OwnChange::Drawn);
        }
        Ok(())
    }

    /// Remove a node and its whole subtree, returning the removed ids.
    ///
    /// The subtree's current projected bounds become damage: removing a node must
    /// clear every pixel it and its descendants occupied, not just the rectangle
    /// the caller remembers.
    pub fn remove(&mut self, id: NodeId) -> Result<Vec<NodeId>, SceneError> {
        self.remove_as(Actor::Compositor, id)
    }

    /// [`Scene::remove`] on behalf of `actor`. The plugin may destroy only nodes it
    /// created, and no subtree that holds a compositor-owned node.
    pub fn remove_as(&mut self, actor: Actor, id: NodeId) -> Result<Vec<NodeId>, SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        let removed = self.subtree_ids(id);
        let foreign = removed
            .iter()
            .copied()
            .find(|node| self.nodes.get(node).is_some_and(|n| n.owner == Actor::Compositor));
        if actor == Actor::Plugin
            && let Some(foreign) = foreign
        {
            return Err(SceneError::NotOwner(foreign));
        }
        let samples: Vec<DamageSample> = removed.iter().filter_map(|node| self.sample(*node)).collect();
        let parent = self.nodes[&id].parent;
        match parent {
            Some(parent) => {
                if let Some(node) = self.nodes.get_mut(&parent) {
                    node.children.retain(|child| *child != id);
                }
            }
            None => self.roots.retain(|root| *root != id),
        }
        if self.root.is_some_and(|root| removed.contains(&root)) {
            self.root = None;
        }
        for node in &removed {
            self.nodes.remove(node);
            self.banded.remove(node);
        }
        for sample in samples {
            self.push_sample(sample);
        }
        match parent {
            Some(parent) => {
                self.dirty.insert(parent);
                self.dirty.extend(self.ancestors(parent));
            }
            None => self.dirty.extend(self.roots.iter().copied()),
        }
        // A picture of the subtree, or of the parent's, shows it no longer.
        for node in removed.iter().copied().chain(parent) {
            self.own_change(node, OwnChange::Drawn);
        }
        Ok(removed)
    }

    /// Move a node under a new parent, or to the root when `parent` is `None`, as
    /// that parent's last child: on top of its new siblings.
    ///
    /// The node keeps its id, its state and its subtree. A node cannot move under
    /// itself or under one of its own descendants, and no subtree may pass
    /// [`MAX_DEPTH`].
    ///
    /// The subtree's bounds before the move and after it both become damage.
    pub fn reparent(&mut self, id: NodeId, parent: Option<NodeId>) -> Result<(), SceneError> {
        self.attach(Actor::Compositor, id, parent, None)
    }

    /// Move a node under a new parent at `index` among that parent's other children.
    /// `index` counts the new siblings without the node itself, so it may equal their
    /// number, which is the same as [`Scene::reparent`].
    pub fn reparent_at(&mut self, id: NodeId, parent: Option<NodeId>, index: usize) -> Result<(), SceneError> {
        self.attach(Actor::Compositor, id, parent, Some(index))
    }

    /// [`Scene::reparent`] on behalf of `actor`. The plugin may move a node it
    /// parented or one that is unparented; it may never move a node the compositor
    /// parented.
    pub fn reparent_as(&mut self, actor: Actor, id: NodeId, parent: Option<NodeId>) -> Result<(), SceneError> {
        self.attach(actor, id, parent, None)
    }

    /// [`Scene::reparent_as`] at `index` among the new siblings, or last when `index` is `None`.
    pub fn reparent_as_at(
        &mut self,
        actor: Actor,
        id: NodeId,
        parent: Option<NodeId>,
        index: Option<usize>,
    ) -> Result<(), SceneError> {
        self.attach(actor, id, parent, index)
    }

    fn attach(
        &mut self,
        actor: Actor,
        id: NodeId,
        parent: Option<NodeId>,
        index: Option<usize>,
    ) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        if actor == Actor::Plugin && self.nodes[&id].parented_by == Some(Actor::Compositor) {
            return Err(SceneError::NotOwner(id));
        }
        let subtree = self.subtree_ids(id);
        if let Some(parent) = parent {
            if !self.nodes.contains_key(&parent) {
                return Err(SceneError::UnknownParent(parent));
            }
            if subtree.contains(&parent) {
                return Err(SceneError::Cycle { node: id, parent });
            }
            if let Some(outer) = self.window_at_or_above(parent)
                && let Some(inner) = subtree.iter().copied().find(|node| self.is_window(*node))
            {
                return Err(SceneError::WindowNested { inner, outer });
            }
            if self.depth_of(parent) + self.subtree_height(id) > MAX_DEPTH {
                return Err(SceneError::TooDeep);
            }
        }
        let others = self
            .siblings_of(parent)
            .iter()
            .filter(|sibling| **sibling != id)
            .count();
        let index = child_index(index, others)?;
        let before: Vec<DamageSample> = subtree.iter().filter_map(|node| self.sample(*node)).collect();
        let old_parent = self.nodes[&id].parent;
        self.siblings_mut(old_parent).retain(|child| *child != id);
        let node = self.nodes.get_mut(&id).expect("node existence checked above");
        node.parent = parent;
        node.parented_by = parent.map(|_| actor);
        self.siblings_mut(parent).insert(index, id);
        for sample in before {
            self.push_sample(sample);
        }
        let after: Vec<DamageSample> = subtree.iter().filter_map(|node| self.sample(*node)).collect();
        for sample in after {
            self.push_sample(sample);
        }
        self.dirty.extend(subtree);
        for ancestor in [old_parent, parent].into_iter().flatten() {
            self.dirty.insert(ancestor);
            self.dirty.extend(self.ancestors(ancestor));
        }
        for node in [Some(id), old_parent, parent].into_iter().flatten() {
            self.own_change(node, OwnChange::Drawn);
        }
        Ok(())
    }

    /// How many nodes lie on the path from a root down to `id`, `id` included.
    fn depth_of(&self, id: NodeId) -> usize {
        let mut depth = 0;
        let mut cursor = Some(id);
        while let Some(node) = cursor {
            depth += 1;
            cursor = self.nodes.get(&node).and_then(Node::parent);
        }
        depth
    }

    /// How many levels the subtree at `id` spans, `id` included.
    fn subtree_height(&self, id: NodeId) -> usize {
        let below = self.nodes.get(&id).map_or(0, |node| {
            node.children
                .iter()
                .map(|child| self.subtree_height(*child))
                .max()
                .unwrap_or(0)
        });
        1 + below
    }

    /// Whether a node exists.
    #[must_use]
    pub fn contains(&self, id: NodeId) -> bool {
        self.nodes.contains_key(&id)
    }

    /// Every node id, in ascending order.
    pub fn node_ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.keys().copied()
    }

    /// One node.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    /// A node's transform.
    #[must_use]
    pub fn transform(&self, id: NodeId) -> Option<&VisualTransform> {
        self.nodes.get(&id).map(Node::transform)
    }

    /// A node's effect chain.
    #[must_use]
    pub fn effects(&self, id: NodeId) -> Option<&Effects> {
        self.nodes.get(&id).map(Node::effects)
    }

    /// The nodes that carry at least one effect pass, in ascending id order.
    pub fn effect_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes
            .iter()
            .filter(|(_, node)| !node.effects().is_empty())
            .map(|(id, _)| *id)
    }

    /// A node's local rectangle, without effect padding.
    #[must_use]
    pub fn bounds(&self, id: NodeId) -> Option<Rect> {
        self.nodes.get(&id).map(Node::bounds)
    }

    /// A node's parent.
    #[must_use]
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes.get(&id).and_then(Node::parent)
    }

    /// A node's children, in paint order.
    #[must_use]
    pub fn children(&self, id: NodeId) -> Option<&[NodeId]> {
        self.nodes.get(&id).map(Node::children)
    }

    /// The root nodes, bottom first: the last root paints on top of the others.
    #[must_use]
    pub fn root_ids(&self) -> &[NodeId] {
        &self.roots
    }

    /// Set a node's transform.
    pub fn set_transform(&mut self, id: NodeId, mut transform: VisualTransform) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        clamp_opacity(&mut transform);
        validate_transform(&transform)?;
        self.change_transform(id, transform);
        Ok(())
    }

    /// Read a property. A width or a height is the node's rectangle's, the others the transform's.
    pub fn property(&self, id: NodeId, property: VisualProperty) -> Result<PropertyValue, SceneError> {
        let node = self.nodes.get(&id).ok_or(SceneError::UnknownNode(id))?;
        Ok(match property {
            VisualProperty::Width => PropertyValue::Number(node.bounds.width as f32),
            VisualProperty::Height => PropertyValue::Number(node.bounds.height as f32),
            _ => property.get(&node.transform).ok_or(SceneError::UnknownNode(id))?,
        })
    }

    /// Write one property.
    ///
    /// The value is applied to a copy first and the copy is checked for a finite,
    /// invertible transform, so a refused value leaves the node exactly as it was.
    /// Depth components are ordinary targets and are accepted and stored. A width or a height
    /// rounds to whole pixels and sets the node's rectangle, as [`Scene::set_bounds`] does, so a
    /// tween of a size draws and hit-tests at the size it presents.
    pub fn set_property(
        &mut self,
        id: NodeId,
        property: VisualProperty,
        value: PropertyValue,
    ) -> Result<(), SceneError> {
        if property.is_size() {
            return self.set_size(id, property, value);
        }
        let mut candidate = *self.transform(id).ok_or(SceneError::UnknownNode(id))?;
        property.apply(&mut candidate, value)?;
        clamp_opacity(&mut candidate);
        validate_transform(&candidate)?;
        self.change_transform(id, candidate);
        Ok(())
    }

    fn set_size(&mut self, id: NodeId, property: VisualProperty, value: PropertyValue) -> Result<(), SceneError> {
        let mut bounds = self.bounds(id).ok_or(SceneError::UnknownNode(id))?;
        let PropertyValue::Number(size) = property.coerce(value)? else {
            return Err(PropertyError::NotTransform { property }.into());
        };
        if !size.is_finite() {
            return Err(PropertyError::NonFinite { property }.into());
        }
        // The rectangle is whole pixels: a size in between rounds, and a negative one is nothing.
        let pixels = size.round().max(0.0) as u32;
        if property == VisualProperty::Width {
            bounds.width = pixels;
        } else {
            bounds.height = pixels;
        }
        self.set_bounds(id, bounds)
    }

    /// Replace a node's effect chain.
    pub fn set_effects(&mut self, id: NodeId, effects: Effects) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        for pass in effects.passes() {
            pass.validate()?;
        }
        self.change(id, |node| node.effects = effects);
        Ok(())
    }

    /// Show or hide a node. A hidden node and its subtree are neither hit nor drawn.
    pub fn set_visible(&mut self, id: NodeId, visible: bool) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        self.change(id, |node| node.visible = visible);
        Ok(())
    }

    /// Holds a node and its subtree out of the picture and out of hits, or lets it back, without changing its `visible`. The
    /// compositor holds a window's node while it waits for the plugin to place it. Where the subtree was, or is, is damaged.
    pub fn set_held(&mut self, id: NodeId, held: bool) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        self.change(id, |node| node.held = held);
        Ok(())
    }

    /// Draws a node and its subtree through `mesh`, over the node's rectangle, or flat for `None`. Where the bent subtree was
    /// and where it is now become damage.
    pub fn set_mesh(&mut self, id: NodeId, mesh: Option<Mesh>) -> Result<(), SceneError> {
        let node = self.nodes.get(&id).ok_or(SceneError::UnknownNode(id))?;
        if node.mesh != mesh {
            self.change(id, |node| node.mesh = mesh);
        }
        Ok(())
    }

    /// The node's own mesh, or `None` when it has none or is unknown.
    #[must_use]
    pub fn mesh(&self, id: NodeId) -> Option<&Mesh> {
        self.nodes.get(&id)?.mesh.as_ref()
    }

    /// The nearest node at or above `id` that has a mesh, which bends `id` with it; `None` when no node does.
    #[must_use]
    pub fn bent_by(&self, id: NodeId) -> Option<NodeId> {
        let mut current = Some(id);
        while let Some(node_id) = current {
            let node = self.nodes.get(&node_id)?;
            if node.mesh.is_some() {
                return Some(node_id);
            }
            current = node.parent;
        }
        None
    }

    /// Clip child hits to this node's rectangle, or lift the clip.
    pub fn set_clip(&mut self, id: NodeId, clip: bool) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        self.change(id, |node| node.clip = clip);
        Ok(())
    }

    /// Paint a node before its parent's own content, or after it again. The subtree's bounds before
    /// and after are damage, because what is shown under the parent's transparent pixels changes.
    pub fn set_behind(&mut self, id: NodeId, behind: bool) -> Result<(), SceneError> {
        let node = self.nodes.get(&id).ok_or(SceneError::UnknownNode(id))?;
        if node.behind != behind {
            self.change(id, |node| node.behind = behind);
        }
        Ok(())
    }

    /// Whether a node paints before its parent's own content, or `None` for an unknown node.
    #[must_use]
    pub fn behind(&self, id: NodeId) -> Option<bool> {
        self.nodes.get(&id).map(Node::behind)
    }

    /// Make a node part of its window's frame, or a layer that is not: a glow or a badge that reaches past the frame must
    /// not widen the shape the window's rounded corners, border and frame shadow follow. The shape changes what is drawn,
    /// so the subtree's bounds before and after are damage.
    pub fn set_framed(&mut self, id: NodeId, framed: bool) -> Result<(), SceneError> {
        let node = self.nodes.get(&id).ok_or(SceneError::UnknownNode(id))?;
        if node.framed != framed {
            // The shape is the window's, which the node's flag widens or stops widening: the window's bounds are the damage.
            let root = node.parent().unwrap_or(id);
            self.change_within(root, id, OwnChange::Drawn, |node| node.framed = framed);
        }
        Ok(())
    }

    /// Whether a node is part of its window's frame, or `None` for an unknown node.
    #[must_use]
    pub fn framed(&self, id: NodeId) -> Option<bool> {
        self.nodes.get(&id).map(Node::framed)
    }

    /// Name the band a node is drawn and picked in ([`Band`]). What covers what over the subtree changes, so its bounds
    /// are damage. The tree refuses it on a node the compositor made; the scene holds what it is given.
    pub fn set_band(&mut self, id: NodeId, band: Band) -> Result<(), SceneError> {
        let node = self.nodes.get(&id).ok_or(SceneError::UnknownNode(id))?;
        if node.band != band {
            self.change(id, |node| node.band = band);
            if band == Band::Normal {
                self.banded.remove(&id);
            } else {
                self.banded.insert(id);
            }
        }
        Ok(())
    }

    /// Whether any node names a band other than [`Band::Normal`].
    #[must_use]
    pub fn has_bands(&self) -> bool {
        !self.banded.is_empty()
    }

    /// The band a node is drawn and picked in: the band of the nearest node at or above it that names one other than
    /// [`Band::Normal`], up to the first node the compositor made. A node the compositor made (the root, a window, a
    /// surface) is `Normal`, and so is what hangs under it unless a node the plugin made in between names a band: the
    /// windows under a node at `Overlay` stay with the windows. `Normal` for an unknown node.
    #[must_use]
    pub fn drawn_band(&self, id: NodeId) -> Band {
        if self.banded.is_empty() {
            return Band::Normal;
        }
        let mut at = Some(id);
        while let Some(current) = at {
            let Some(node) = self.nodes.get(&current) else {
                break;
            };
            if node.owner == Actor::Compositor {
                break;
            }
            if node.band != Band::Normal {
                return node.band;
            }
            at = node.parent;
        }
        Band::Normal
    }

    /// Let a node be the target of a hit, or make it pass hits through to what is under it.
    /// Input does not change what is drawn, so it causes no damage.
    pub fn set_input(&mut self, id: NodeId, input: bool) -> Result<(), SceneError> {
        let node = self.nodes.get_mut(&id).ok_or(SceneError::UnknownNode(id))?;
        node.input = input;
        Ok(())
    }

    /// Make a node give way to windows (`yield_to_windows`), or take hits in the stacking order again. A node that gives way
    /// takes a hit at a point only where no window would take it: see [`Scene::hit_test_where`]. It changes no pixels, so it
    /// causes no damage.
    pub fn set_yields_to_windows(&mut self, id: NodeId, yields: bool) -> Result<(), SceneError> {
        let node = self.nodes.get_mut(&id).ok_or(SceneError::UnknownNode(id))?;
        node.yields = yields;
        Ok(())
    }

    /// Let a node take hits over a rectangle larger than its own, in its local plane, or take them over its bounds
    /// alone again with `None`. A window whose client has a subsurface beyond the window's own surface is drawn
    /// by its bounds and hit over the whole surface tree. The extent changes no pixels, so it causes no damage.
    pub fn set_hit_extent(&mut self, id: NodeId, extent: Option<Rect>) -> Result<(), SceneError> {
        if let Some(extent) = extent {
            check_rect_bounds(extent)?;
        }
        let node = self.nodes.get_mut(&id).ok_or(SceneError::UnknownNode(id))?;
        node.hit_extent = extent;
        Ok(())
    }

    /// Let a node draw pixels over a rectangle larger than its own, in its local plane, or draw only inside its bounds
    /// again with `None`. A window whose buffer reaches past its window geometry is a node of the geometry's size that
    /// draws the whole buffer. The old and new extents become damage.
    pub fn set_draw_extent(&mut self, id: NodeId, extent: Option<Rect>) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        if let Some(extent) = extent {
            check_rect_bounds(extent)?;
        }
        self.change(id, |node| node.draw_extent = extent);
        Ok(())
    }

    /// The rectangle a node's own plane draws a local rectangle `local` at, on the output plane: where the pixels of a
    /// node's picture land when the picture does not start at the node's own corner. `None` for a missing node, or
    /// when a corner lies behind the eye.
    #[must_use]
    pub fn project_local(&self, id: NodeId, local: Rect) -> Option<RectF> {
        let world = self.world_matrix(id)?;
        project_bounds(&world, local.to_f64())
    }

    /// Set a node's own rectangle. The old and new rectangles become damage.
    /// A rectangle past [`BOUND`] is refused, not clamped.
    pub fn set_bounds(&mut self, id: NodeId, bounds: Rect) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        check_rect_bounds(bounds)?;
        self.change(id, |node| node.bounds = bounds);
        self.refresh_space(id);
        Ok(())
    }

    /// The class the schema gives a node, or `None` when it has none.
    #[must_use]
    pub fn class(&self, id: NodeId) -> Option<&str> {
        self.nodes.get(&id).and_then(|node| node.class.as_deref())
    }

    /// Set a node's class. The class is schema metadata and changes no pixels.
    ///
    /// A node cannot become a `window` while a window is above it or inside it ([`SceneError::WindowNested`]).
    pub fn set_class(&mut self, id: NodeId, class: Option<String>) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        if class.as_deref() == Some(WINDOW_CLASS) {
            if let Some(outer) = self.nodes[&id]
                .parent
                .and_then(|parent| self.window_at_or_above(parent))
            {
                return Err(SceneError::WindowNested { inner: id, outer });
            }
            let below = self.subtree_ids(id);
            if let Some(inner) = below.into_iter().skip(1).find(|node| self.is_window(*node)) {
                return Err(SceneError::WindowNested { inner, outer: id });
            }
        }
        let node = self.nodes.get_mut(&id).expect("node existence checked above");
        let was_camera = node.class.as_deref() == Some(CAMERA_CLASS);
        node.class = class;
        if was_camera && node.class.as_deref() != Some(CAMERA_CLASS) && node.kind != NodeKind::Visual {
            self.change(id, |node| node.kind = NodeKind::Visual);
        }
        self.refresh_space(id);
        // A window's look is drawn round its frame, any other node's round its own rectangle.
        self.own_change(id, OwnChange::Drawn);
        Ok(())
    }

    /// Whether a node is of class `window`.
    fn is_window(&self, id: NodeId) -> bool {
        self.class(id) == Some(WINDOW_CLASS)
    }

    /// The nearest window that is `id` or above it, or `None` when there is none.
    fn window_at_or_above(&self, id: NodeId) -> Option<NodeId> {
        let mut current = Some(id);
        while let Some(node) = current {
            if self.is_window(node) {
                return Some(node);
            }
            current = self.nodes.get(&node).and_then(Node::parent);
        }
        None
    }

    /// Makes a `camera` node a perspective space or a flat node from what it holds now. One whose `projection` is
    /// `perspective` and whose height is positive projects its children with its `fov`, `near` and `far` (60 degrees, 0.1
    /// and 1000 logical pixels when it sets none); one whose values cannot be projected is flat. A node of another class
    /// keeps its kind. A change of kind damages the node's subtree where it was and where it is now.
    fn refresh_space(&mut self, id: NodeId) {
        let Some(node) = self.nodes.get(&id) else {
            return;
        };
        if node.class.as_deref() != Some(CAMERA_CLASS) {
            return;
        }
        let perspective = self.text(id, "projection") == Some("perspective");
        let kind = if perspective {
            let number = |key: &str, default: f64| self.number(id, key).unwrap_or(default) as f32;
            let camera = Camera::perspective(number("fov", 60.0), number("near", 0.1), number("far", 1000.0));
            match camera.validate(node.bounds.to_f64()) {
                Ok(()) => NodeKind::Space(camera),
                Err(_) => NodeKind::Visual,
            }
        } else {
            NodeKind::Visual
        };
        if node.kind != kind {
            self.change(id, |node| node.kind = kind);
        }
    }

    /// The value the tree last accepted for `key` on a node, or `None` when it has none.
    /// Read by the tree and its snapshot; the scene draws nothing from it.
    #[must_use]
    pub fn value(&self, id: NodeId, key: &str) -> Option<&TreeValue> {
        self.nodes.get(&id)?.values.get(key)
    }

    /// Every value the tree has accepted on a node, by schema name, in name order.
    pub fn values(&self, id: NodeId) -> impl Iterator<Item = (&str, &TreeValue)> {
        self.nodes
            .get(&id)
            .into_iter()
            .flat_map(|node| node.values.iter().map(|(key, value)| (key.as_str(), value)))
    }

    /// Store the value the tree accepted for `key` on a node. It damages no pixels by itself, except a byte value and a
    /// camera's `projection`, `fov`, `near` and `far`: bytes are what a `buffer` shows, so writing them bumps the node's
    /// [`Scene::content_revision`], damages the node's bounds and marks the node dirty for anything drawn from it, and a
    /// camera's projection decides whether it is a perspective space ([`Scene::refresh_space`]).
    pub fn set_value(&mut self, id: NodeId, key: &str, value: TreeValue) -> Result<(), SceneError> {
        let node = self.nodes.get_mut(&id).ok_or(SceneError::UnknownNode(id))?;
        let bytes = matches!(value, TreeValue::Bytes(_));
        node.values.insert(key.to_owned(), value);
        if bytes {
            node.content_revision += 1;
            if let Some(sample) = self.sample(id) {
                self.push_sample(sample);
            }
            self.dirty.insert(id);
            self.dirty.extend(self.ancestors(id));
            self.own_change(id, OwnChange::Drawn);
        }
        if matches!(key, "projection" | "fov" | "near" | "far") {
            self.refresh_space(id);
        }
        Ok(())
    }

    /// Store the picture the tree accepted for a `buffer`'s `pixels`, already checked by [`crate::pixels::decode`] (or
    /// empty). The node's `pixels` value is what the tree echoes ([`crate::pixels::echoed`]: the header and the damage);
    /// the rows are held for [`Scene::take_pixels`] until the composer takes them. It bumps the node's
    /// [`Scene::content_revision`] and damages what changed: only the picture's damage rectangles, mapped onto the
    /// node's rectangle and grown by how far the node's passes read around a pixel, when the picture keeps its size, names
    /// damage and the node is drawn flat; the node's whole area otherwise.
    pub fn set_pixels(&mut self, id: NodeId, bytes: Vec<u8>) -> Result<(), SceneError> {
        let node = self.nodes.get_mut(&id).ok_or(SceneError::UnknownNode(id))?;
        let kept_size = match node.values.get("pixels") {
            Some(TreeValue::Bytes(echoed)) => {
                crate::pixels::echoed_size(echoed).is_some_and(|size| Some(size) == crate::pixels::echoed_size(&bytes))
            }
            _ => false,
        };
        node.values
            .insert("pixels".to_owned(), TreeValue::Bytes(crate::pixels::echoed(&bytes)));
        node.content_revision += 1;
        node.pixels = Some(if bytes.is_empty() {
            PendingPixels::Cleared
        } else {
            PendingPixels::Picture(std::sync::Arc::new(bytes))
        });
        let partial = self.partial_damage(id, kept_size);
        match partial {
            Some(rects) => self.pending.extend(rects),
            None => {
                if let Some(sample) = self.sample(id) {
                    self.push_sample(sample);
                }
            }
        }
        self.dirty.insert(id);
        self.dirty.extend(self.ancestors(id));
        self.own_change(id, OwnChange::Drawn);
        Ok(())
    }

    /// The output-plane rectangles a picture's damage covers, or `None` when the whole node is to be damaged: the size
    /// changed, the picture names no damage, the node or an ancestor draws through a mesh or a pass that reads pixels
    /// around the one it draws without a known reach, or the node is not drawn flat. A node whose own passes read around
    /// a pixel ([`crate::Effects::read_reach`]) has each rectangle grown by that reach.
    fn partial_damage(&self, id: NodeId, kept_size: bool) -> Option<Vec<Rect>> {
        let node = self.nodes.get(&id)?;
        let PendingPixels::Picture(bytes) = node.pixels.as_ref()? else {
            return None;
        };
        let picture = crate::pixels::decode(bytes).ok()?;
        if !kept_size || picture.damage.is_empty() || node.mesh.is_some() {
            return None;
        }
        // An ancestor's effects are in its own plane, not this node's: they must read each pixel in place.
        let mut parent = node.parent;
        while let Some(ancestor) = parent.and_then(|parent| self.nodes.get(&parent)) {
            if ancestor.mesh.is_some() || !ancestor.effects.passes().iter().all(crate::Pass::reads_in_place) {
                return None;
            }
            parent = ancestor.parent;
        }
        let reach = node.effects.read_reach()?;
        let world = self.world_matrix(id)?;
        if world.m[3] != [0.0, 0.0, 0.0, 1.0] {
            return None;
        }
        let (sx, sy) = (
            f64::from(node.bounds.width) / f64::from(picture.width),
            f64::from(node.bounds.height) / f64::from(picture.height),
        );
        picture
            .damage
            .iter()
            .map(|rect| {
                let local = reach.expand(RectF {
                    x: f64::from(node.bounds.x) + f64::from(rect.x) * sx,
                    y: f64::from(node.bounds.y) + f64::from(rect.y) * sy,
                    width: f64::from(rect.width) * sx,
                    height: f64::from(rect.height) * sy,
                });
                project_bounds(&world, local).map(|bounds| bounds.to_pixel())
            })
            .collect()
    }

    /// The picture [`Scene::set_pixels`] stored and [`Scene::take_pixels`] has not taken yet, whole (header, damage and
    /// rows), or `None` when the node was not given one since, or was given none.
    #[must_use]
    pub fn pixels(&self, id: NodeId) -> Option<&[u8]> {
        match self.nodes.get(&id)?.pixels.as_ref()? {
            PendingPixels::Picture(bytes) => Some(bytes.as_slice()),
            PendingPixels::Cleared => None,
        }
    }

    /// What was written to a `buffer`'s `pixels` since the last call, handed over for good: the scene keeps no copy of
    /// a picture the renderer's side has taken, so the rows exist once (in the composer, which draws them) and not
    /// twice. The tree still echoes the header and damage as the node's `pixels` value, and the size of the picture
    /// is kept in it, so damage and a snapshot do not need the rows.
    pub fn take_pixels(&mut self, id: NodeId) -> PixelsUpdate {
        match self.nodes.get_mut(&id).and_then(|node| node.pixels.take()) {
            None => PixelsUpdate::Unchanged,
            Some(PendingPixels::Cleared) => PixelsUpdate::Cleared,
            Some(PendingPixels::Picture(bytes)) => {
                // Written by the transaction that applied it, and shared only with the working copy that transaction
                // made, which is gone by now: the rows are moved out, not copied.
                PixelsUpdate::Picture(std::sync::Arc::try_unwrap(bytes).unwrap_or_else(|shared| (*shared).clone()))
            }
        }
    }

    /// How many byte values the tree has written to a node, or `None` for an unknown node. It changes whenever a
    /// `buffer`'s `pixels` is written, even to the same bytes.
    #[must_use]
    pub fn content_revision(&self, id: NodeId) -> Option<u64> {
        self.nodes.get(&id).map(|node| node.content_revision)
    }

    /// The bytes the tree last accepted for `key` on a node, or `None` when it holds none.
    #[must_use]
    pub fn bytes(&self, id: NodeId, key: &str) -> Option<&[u8]> {
        match self.value(id, key)? {
            TreeValue::Bytes(bytes) => Some(bytes.as_slice()),
            _ => None,
        }
    }

    /// The text the scene stores for `key` on a node, or `None` when it stores none.
    #[must_use]
    pub fn text(&self, id: NodeId, key: &str) -> Option<&str> {
        match self.value(id, key)? {
            TreeValue::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }

    /// Store a text property on a node. Text is read by the tree and its snapshot, not drawn, so it damages no pixels; a
    /// camera's `projection` is the one text that changes how its children are drawn ([`Scene::refresh_space`]).
    pub fn set_text(&mut self, id: NodeId, key: &str, value: String) -> Result<(), SceneError> {
        self.set_value(id, key, TreeValue::Text(value))
    }

    /// The node a reference property names on a node, or `None` when it names none.
    #[must_use]
    pub fn reference(&self, id: NodeId, key: &str) -> Option<NodeId> {
        match self.value(id, key)? {
            TreeValue::Node(target) => *target,
            _ => None,
        }
    }

    /// Store or clear a node reference. The target need not exist yet: a dangling reference
    /// is the compositor's to ignore. A reference is read by the compositor, not drawn, so it
    /// damages no pixels; the node is marked dirty so anything derived from it is refreshed.
    pub fn set_reference(&mut self, id: NodeId, key: &str, target: Option<NodeId>) -> Result<(), SceneError> {
        self.set_value(id, key, TreeValue::Node(target))?;
        self.dirty.insert(id);
        self.own_change(id, OwnChange::Drawn);
        Ok(())
    }

    /// The node a View draws, from its `source` reference.
    #[must_use]
    pub fn source(&self, id: NodeId) -> Option<NodeId> {
        self.reference(id, "source")
    }

    /// Set or clear a View's `source` reference.
    pub fn set_source(&mut self, id: NodeId, source: Option<NodeId>) -> Result<(), SceneError> {
        self.set_reference(id, "source", source)
    }

    /// The camera a View draws through, from its `camera` reference.
    #[must_use]
    pub fn camera(&self, id: NodeId) -> Option<NodeId> {
        self.reference(id, "camera")
    }

    /// Set or clear a View's `camera` reference.
    pub fn set_camera(&mut self, id: NodeId, camera: Option<NodeId>) -> Result<(), SceneError> {
        self.set_reference(id, "camera", camera)
    }

    /// The number a property stores on a node, or `None` when it stores none.
    #[must_use]
    pub fn number(&self, id: NodeId, key: &str) -> Option<f64> {
        match self.value(id, key)? {
            TreeValue::Double(number) => Some(*number),
            _ => None,
        }
    }

    /// The whole number a property stores on a node (a `uint`), or `None` when it stores none.
    #[must_use]
    pub fn unsigned(&self, id: NodeId, key: &str) -> Option<u64> {
        match self.value(id, key)? {
            TreeValue::Uint(number) => Some(*number),
            _ => None,
        }
    }

    /// Store a number property on a node. Read by the compositor, not drawn, so it damages no
    /// pixels; the node is marked dirty so anything derived from it is refreshed.
    pub fn set_number(&mut self, id: NodeId, key: &str, value: f64) -> Result<(), SceneError> {
        self.set_value(id, key, TreeValue::Double(value))?;
        self.dirty.insert(id);
        self.own_change(id, OwnChange::Drawn);
        Ok(())
    }

    /// The root node the plugin attaches to, if one is set.
    #[must_use]
    pub const fn root(&self) -> Option<NodeId> {
        self.root
    }

    /// Name the root node. The named node must exist.
    pub fn set_root(&mut self, root: Option<NodeId>) -> Result<(), SceneError> {
        if let Some(id) = root
            && !self.nodes.contains_key(&id)
        {
            return Err(SceneError::UnknownNode(id));
        }
        self.root = root;
        Ok(())
    }

    /// Whether a node is visible, or `None` for an unknown node.
    #[must_use]
    pub fn visible(&self, id: NodeId) -> Option<bool> {
        self.nodes.get(&id).map(Node::visible)
    }

    /// Whether a node clips its children's hits, or `None` for an unknown node.
    #[must_use]
    pub fn clip(&self, id: NodeId) -> Option<bool> {
        self.nodes.get(&id).map(Node::clip)
    }

    /// Whether a node can be hit, or `None` for an unknown node.
    #[must_use]
    pub fn input(&self, id: NodeId) -> Option<bool> {
        self.nodes.get(&id).map(Node::input)
    }

    /// Whether a point of a node's own plane would hit it: the node takes input, and the point lies in its rectangle
    /// or in the rectangle it also takes hits over. This is the rule the pick applies to each node, for a pick that
    /// does not go through [`Scene::hit_test_where`] (a ray passing into a View); such a pick chooses among the nodes
    /// it hits with a [`YieldingPick`], as the main screen's does.
    #[must_use]
    pub fn takes_hit_at(&self, id: NodeId, local: PointF) -> bool {
        self.nodes.get(&id).is_some_and(|node| {
            node.input
                && (contains_point(node.bounds, local)
                    || node.hit_extent.is_some_and(|extent| contains_point(extent, local)))
        })
    }

    /// Whether `id` gives way to windows (`yield_to_windows`). `false` for an unknown node.
    #[must_use]
    pub fn yields_to_windows(&self, id: NodeId) -> bool {
        self.nodes.get(&id).is_some_and(Node::yields_to_windows)
    }

    /// Whether a hit on `id` is a window taking it, under the rule of `yield_to_windows`: `id` is a window, or a window's
    /// descendant (its surfaces, its titlebar, its buttons), and does not itself give way to windows.
    #[must_use]
    pub fn is_window_part(&self, id: NodeId) -> bool {
        !self.yields_to_windows(id) && self.window_at_or_above(id).is_some()
    }

    /// A node's effective opacity: its own opacity times every ancestor's, up to the
    /// root, or `None` for an unknown node. A child of a half-transparent parent is
    /// therefore at most half opaque, however opaque it is on its own.
    #[must_use]
    pub fn composed_opacity(&self, id: NodeId) -> Option<f32> {
        let mut opacity = 1.0_f32;
        let mut current = Some(id);
        while let Some(node_id) = current {
            let node = self.nodes.get(&node_id)?;
            opacity *= node.transform.opacity;
            current = node.parent;
        }
        Some(opacity)
    }

    /// Whether a node draws: it and every ancestor are visible, and its composed opacity is above
    /// zero. An unknown node does not draw.
    #[must_use]
    pub fn drawn(&self, id: NodeId) -> bool {
        let mut opacity = 1.0_f32;
        let mut current = Some(id);
        while let Some(node_id) = current {
            let Some(node) = self.nodes.get(&node_id) else {
                return false;
            };
            if !node.visible() {
                return false;
            }
            opacity *= node.transform.opacity;
            current = node.parent;
        }
        opacity > 0.0
    }

    /// Every node a drawn View shows: the subtree under each drawn View's `source`. A View whose
    /// source is missing, or which sits inside its own source, shows nothing. One pass over the
    /// tree: a node reached through two Views is listed once and its subtree is walked once.
    #[must_use]
    pub fn view_shown_nodes(&self) -> BTreeSet<NodeId> {
        let mut views = Vec::new();
        let mut stack: Vec<NodeId> = self.root_ids().to_vec();
        while let Some(node) = stack.pop() {
            if self.class(node) == Some("view") && self.drawn(node) {
                views.push(node);
            }
            stack.extend(self.children(node).unwrap_or(&[]));
        }
        let mut shown = BTreeSet::new();
        for view in views {
            let Some(source) = self.source(view).filter(|source| self.contains(*source)) else {
                continue;
            };
            if self.is_within(view, source) {
                continue;
            }
            let mut below = vec![source];
            while let Some(node) = below.pop() {
                if shown.insert(node) {
                    below.extend(self.children(node).unwrap_or(&[]));
                }
            }
        }
        shown
    }

    /// Whether `id` is `root` or lies below it. Walks up from `id`, so it ends at the root.
    fn is_within(&self, id: NodeId, root: NodeId) -> bool {
        let mut current = Some(id);
        while let Some(node) = current {
            if node == root {
                return true;
            }
            current = self.parent(node);
        }
        false
    }

    /// Raise a node to paint last among its siblings, on top of all of them.
    pub fn raise(&mut self, id: NodeId) -> Result<(), SceneError> {
        let parent = self.parent_of_existing(id)?;
        let last = self.siblings_of(parent).len() - 1;
        self.move_to(id, last)
    }

    /// Lower a node to paint first among its siblings, below all of them.
    pub fn lower(&mut self, id: NodeId) -> Result<(), SceneError> {
        self.move_to(id, 0)
    }

    /// Move a node to `index` among its siblings: `0` paints first and the last
    /// index paints on top. An index past the last sibling is refused.
    pub fn move_to(&mut self, id: NodeId, index: usize) -> Result<(), SceneError> {
        let parent = self.parent_of_existing(id)?;
        let mut order = self.siblings_of(parent).to_vec();
        let len = order.len();
        if index >= len {
            return Err(SceneError::IndexOutOfRange { index, len });
        }
        let from = order
            .iter()
            .position(|sibling| *sibling == id)
            .expect("a node is among its siblings");
        order.remove(from);
        order.insert(index, id);
        self.apply_order(parent, order);
        Ok(())
    }

    /// Replace a parent's children (or the roots for `None`) with `order`, which must
    /// name each current child exactly once. Anything else is refused, so a bad
    /// batch changes nothing.
    pub fn set_order(&mut self, parent: Option<NodeId>, order: &[NodeId]) -> Result<(), SceneError> {
        if let Some(parent) = parent
            && !self.nodes.contains_key(&parent)
        {
            return Err(SceneError::UnknownParent(parent));
        }
        let current: BTreeSet<NodeId> = self.siblings_of(parent).iter().copied().collect();
        let given: BTreeSet<NodeId> = order.iter().copied().collect();
        if given.len() != order.len() || given != current {
            return Err(SceneError::NotAPermutation { parent });
        }
        self.apply_order(parent, order.to_vec());
        Ok(())
    }

    fn parent_of_existing(&self, id: NodeId) -> Result<Option<NodeId>, SceneError> {
        self.nodes
            .get(&id)
            .map(|node| node.parent)
            .ok_or(SceneError::UnknownNode(id))
    }

    /// Replace one parent's sibling order. Every sibling whose paint order against
    /// another sibling flipped, with its subtree, is damaged before and after: those
    /// are the only pixels whose top-most painter can change.
    fn apply_order(&mut self, parent: Option<NodeId>, order: Vec<NodeId>) {
        let position: BTreeMap<NodeId, usize> = order.iter().enumerate().map(|(index, id)| (*id, index)).collect();
        let previous = self.siblings_of(parent).to_vec();
        let mut flipped = BTreeSet::new();
        for (index, earlier) in previous.iter().enumerate() {
            for later in &previous[index + 1..] {
                if position[earlier] > position[later] {
                    flipped.insert(*earlier);
                    flipped.insert(*later);
                }
            }
        }
        let damaged: Vec<NodeId> = flipped.iter().flat_map(|node| self.subtree_ids(*node)).collect();
        let before: Vec<DamageSample> = damaged.iter().filter_map(|node| self.sample(*node)).collect();
        *self.siblings_mut(parent) = order;
        let after: Vec<DamageSample> = damaged.iter().filter_map(|node| self.sample(*node)).collect();
        for sample in before.into_iter().chain(after) {
            self.push_sample(sample);
        }
        if let Some(parent) = parent.filter(|_| !flipped.is_empty()) {
            self.own_change(parent, OwnChange::Drawn);
        }
        for node in flipped {
            self.dirty.insert(node);
            self.dirty.extend(self.ancestors(node));
        }
    }

    /// A parent's children in paint order, or the roots for `None`.
    fn siblings_of(&self, parent: Option<NodeId>) -> &[NodeId] {
        match parent {
            Some(parent) => &self.nodes[&parent].children,
            None => &self.roots,
        }
    }

    fn siblings_mut(&mut self, parent: Option<NodeId>) -> &mut Vec<NodeId> {
        match parent {
            Some(parent) => {
                &mut self
                    .nodes
                    .get_mut(&parent)
                    .expect("parent of an existing node exists")
                    .children
            }
            None => &mut self.roots,
        }
    }

    /// Declare or replace an output rectangle.
    ///
    /// A new output has never been drawn, so the caller asks for its first frame
    /// with [`Scene::damage_output`] instead of the scene inventing damage on the
    /// frame an output appears.
    pub fn set_output(&mut self, output: OutputId, rect: Rect) {
        self.outputs.insert(output, rect);
    }

    /// Remove an output.
    pub fn remove_output(&mut self, output: OutputId) -> Option<Rect> {
        self.full.remove(&output);
        self.outputs.remove(&output)
    }

    /// Mark a whole output as needing a redraw, for its first frame or a
    /// renderer reset.
    pub fn damage_output(&mut self, output: OutputId) {
        if self.outputs.contains_key(&output) {
            self.full.insert(output);
        }
    }

    /// Damages a global rectangle on every output it touches, for a change the scene
    /// graph does not hold, such as the pointer's cursor. An empty rectangle damages
    /// nothing.
    pub fn damage_rect(&mut self, rect: Rect) {
        if !rect.is_empty() {
            self.pending.push(rect);
        }
    }

    /// Damages parts of a node's own picture, `parts` in its local plane (its bounds' coordinates), where its world matrix
    /// places them: what a client drew into part of its buffer. Returns `false` and damages nothing when part of the picture
    /// cannot change alone, so the caller damages the whole node: a node or an ancestor that draws through a pass that reads
    /// pixels around the one it draws ([`crate::Pass::reads_in_place`]) or through a mesh, a node a perspective places, and
    /// a node that does not exist. A part with no area damages nothing.
    pub fn damage_part(&mut self, id: NodeId, parts: &[RectF]) -> bool {
        let Some(world) = self.world_matrix(id) else {
            return false;
        };
        if world.m[3] != [0.0, 0.0, 0.0, 1.0] {
            return false;
        }
        let mut current = Some(id);
        while let Some(node_id) = current {
            let Some(node) = self.nodes.get(&node_id) else {
                return false;
            };
            if node.mesh.is_some() || !node.effects.passes().iter().all(crate::Pass::reads_in_place) {
                return false;
            }
            current = node.parent;
        }
        let mut rects = Vec::with_capacity(parts.len());
        for part in parts.iter().filter(|part| part.width > 0.0 && part.height > 0.0) {
            let Some(rect) = project_bounds(&world, *part) else {
                return false;
            };
            rects.push(rect.to_pixel());
        }
        self.pending.extend(rects);
        true
    }

    /// Where the nodes a mesh bends draw on the output plane: each node that carries a mesh and every node under it, their
    /// projected bounds with the room the mesh moves them by. `None` when one of them cannot be placed (a corner lies
    /// behind the eye).
    #[must_use]
    pub fn bent_areas(&self) -> Option<Vec<Rect>> {
        let mut areas = Vec::new();
        for (id, node) in &self.nodes {
            if node.mesh.is_none() {
                continue;
            }
            for member in self.subtree_ids(*id) {
                areas.push(self.absolute_bounds(member)?);
            }
        }
        Some(areas)
    }

    /// Every declared output.
    #[must_use]
    pub fn outputs(&self) -> &BTreeMap<OutputId, Rect> {
        &self.outputs
    }

    /// The damage rectangle budget per output.
    #[must_use]
    pub const fn damage_rect_limit(&self) -> usize {
        self.damage_rect_limit
    }

    /// Set the damage rectangle budget; zero is raised to one.
    pub fn set_damage_rect_limit(&mut self, limit: usize) {
        self.damage_rect_limit = limit.max(1);
    }

    /// Nodes whose composed bounds are stale.
    #[must_use]
    pub fn dirty(&self) -> &BTreeSet<NodeId> {
        &self.dirty
    }

    /// Take the dirty set, leaving it empty.
    pub fn take_dirty(&mut self) -> BTreeSet<NodeId> {
        std::mem::take(&mut self.dirty)
    }

    /// What changed of each node itself since the last call ([`OwnChange`]), leaving the record empty. A node that only
    /// moved with an ancestor is not in it, though it is dirty.
    pub fn take_own_changes(&mut self) -> BTreeMap<NodeId, OwnChange> {
        std::mem::take(&mut self.own_changes)
    }

    /// Marks a node and its ancestors dirty without changing any property or damaging pixels,
    /// for content the scene does not hold (a window's buffer) that something derived from the
    /// node, such as a View's picture, must re-read. The node is [`OwnChange::Drawn`].
    pub fn mark_dirty(&mut self, id: NodeId) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::UnknownNode(id));
        }
        self.dirty.insert(id);
        self.dirty.extend(self.ancestors(id));
        self.own_change(id, OwnChange::Drawn);
        Ok(())
    }

    /// The camera projection that applies to a node's subtree.
    ///
    /// The nearest ancestor space wins, and a plain desktop has no space, so the
    /// answer is orthographic. `None` means the node does not exist.
    #[must_use]
    pub fn projection_for(&self, id: NodeId) -> Option<Projection> {
        let mut current = self.nodes.get(&id)?.parent;
        while let Some(ancestor) = current {
            let node = &self.nodes[&ancestor];
            if let NodeKind::Space(camera) = node.kind {
                return Some(camera.projection);
            }
            current = node.parent;
        }
        Some(Projection::Orthographic)
    }

    /// A node's projected pixel bounds, including effect padding.
    ///
    /// `None` for a missing node, or when a corner of the node lies behind the eye.
    /// The bound is the bounding box of the projected corners.
    #[must_use]
    pub fn absolute_bounds(&self, id: NodeId) -> Option<Rect> {
        let node = self.nodes.get(&id)?;
        let world = self.world_matrix(id)?;
        project_bounds(&world, self.visual_area(id, node)).map(|bounds| bounds.to_pixel())
    }

    /// The local rectangle a node can draw into: its bounds and its effects' padding, and, for a window whose shadow
    /// follows its frame or that carries a border, the decoration children that lie outside it (a titlebar above the
    /// content), each with the same padding. The shadow and the border are drawn around that whole frame, so a
    /// change to either has to repaint what they cover above the bar too. A node bent by its own mesh or an
    /// ancestor's ([`Scene::bent_by`]) can draw as far past that as the mesh moves a vertex.
    fn visual_area(&self, id: NodeId, node: &Node) -> RectF {
        let area = self.flat_area(id, node);
        match self.bend_reach(id) {
            Some(reach) => reach.expand(area),
            None => area,
        }
    }

    /// [`Scene::visual_area`] before a mesh bends it.
    fn flat_area(&self, id: NodeId, node: &Node) -> RectF {
        let own = node.visual_local();
        if !(node.effects.has_frame_shadow() || node.effects.has("border")) || self.class(id) != Some("window") {
            return own;
        }
        let padding = node.effects.padding();
        node.children
            .iter()
            .filter_map(|child| self.nodes.get(child))
            .filter(|child| child.framed)
            .fold(own, |area, child| {
                let offset = child.transform.base.offset;
                let bounds = child.bounds.to_f64();
                let local = RectF::new(bounds.x + offset.x, bounds.y + offset.y, bounds.width, bounds.height);
                area.union(padding.expand(local))
            })
    }

    /// How far the mesh that bends `id` ([`Scene::bent_by`]) moves a point past each side, in `id`'s own pixels: the
    /// mesh's reach, grown where a node between them is scaled down, so the damage is never too small.
    fn bend_reach(&self, id: NodeId) -> Option<crate::EffectExtent> {
        let mut factor = 1.0_f64;
        let mut current = id;
        loop {
            let node = self.nodes.get(&current)?;
            if let Some(mesh) = &node.mesh {
                let reach = mesh.reach();
                return Some(crate::EffectExtent {
                    left: reach.left * factor,
                    top: reach.top * factor,
                    right: reach.right * factor,
                    bottom: reach.bottom * factor,
                });
            }
            let scale = node.transform.base.scale;
            factor = (factor / scale.x.abs().min(scale.y.abs()).max(1e-3)).min(1e3);
            current = node.parent?;
        }
    }

    /// The rectangle a node's subtree draws into, in the node's own plane and in whole pixels (rounded outward), or
    /// `None` for an unknown node. This is the rectangle a capture of the node as a window has to cover.
    ///
    /// It is the union of the node's own area ([`Scene::absolute_bounds`]'s local rectangle: its bounds, its `draw_extent`
    /// and its effects' padding, with the room a frame shadow or a border takes around its decoration children) and the
    /// same area of every node below it that draws, each placed in the node's plane by the transforms between them.
    ///
    /// What does not count:
    /// - the node's own `visible`, `opacity` and placement transform: the extent is the subtree as it is, not as the
    ///   plugin now shows it, so a hidden, faded or moved window has the extent it would show;
    /// - a descendant that is not `visible`, or whose own opacity is 0, and everything under it;
    /// - what a `clip` cuts: a node with `clip` set cuts everything under it to its own rectangle, so a child that
    ///   reaches past a clipping ancestor adds only the part inside it, and one wholly outside adds nothing. The node's own
    ///   `clip` cuts its children too. A rotated clip cuts to the bounding box of its projected rectangle;
    /// - a descendant with an empty rectangle, or one a perspective camera puts behind the eye.
    #[must_use]
    pub fn subtree_extent(&self, root: NodeId) -> Option<Rect> {
        let root_node = self.nodes.get(&root)?;
        let mut extent = self.visual_area(root, root_node);
        let root_clip = root_node.clip.then(|| root_node.bounds.to_f64());
        let mut pending = vec![(root, root_node.content_matrix(), root_clip)];
        while let Some((parent, frame, clip)) = pending.pop() {
            for child in self.nodes.get(&parent).map_or(&[][..], |node| &node.children[..]) {
                let Some(node) = self.nodes.get(child) else {
                    continue;
                };
                if !node.visible() || node.transform.opacity <= 0.0 {
                    continue;
                }
                let world = frame.mul(&node.local_matrix());
                if let Some(drawn) = project_bounds(&world, self.visual_area(*child, node))
                    && let Some(shown) = clipped(clip, drawn)
                {
                    extent = extent.union(shown);
                }
                let below = if node.clip {
                    // What a clipping node holds is cut to its rectangle, and nothing is left when that is wholly cut away.
                    let Some(cut) =
                        project_bounds(&world, node.bounds.to_f64()).and_then(|bounds| clipped(clip, bounds))
                    else {
                        continue;
                    };
                    Some(cut)
                } else {
                    clip
                };
                pending.push((*child, world.mul(&node.content_matrix()), below));
            }
        }
        Some(extent.to_pixel())
    }

    /// A node's own rectangle on the output plane, before its effect padding, as its current
    /// transform places it. A renderer draws a window's content here, so a moved or scaled node
    /// shows where its animated pose puts it rather than where its target is.
    #[must_use]
    pub fn content_bounds(&self, id: NodeId) -> Option<RectF> {
        let node = self.nodes.get(&id)?;
        let world = self.world_matrix(id)?;
        project_bounds(&world, node.bounds.to_f64())
    }

    /// The nearest node containing a point on the output plane; equal depths go to
    /// the topmost node in paint order.
    #[must_use]
    pub fn hit_test(&self, point: PointF) -> Option<Hit> {
        self.hit_test_where(point, &|_| true)
    }

    /// The nearest input node containing a point on the output plane that `accept` admits.
    /// A node it refuses passes the hit through to what lies under it, as an input-unset node
    /// does. Equal depths go to the topmost node in paint order.
    ///
    /// A node that gives way to windows (`yield_to_windows`) takes the hit only where no window would take it: when any
    /// window part ([`Scene::is_window_part`]) that `accept` admits is under the point, wherever it is stacked, the hit
    /// goes to the topmost node that does not give way. Among the nodes that do not give way, and among those that do, the
    /// stacking order decides as before. A wallpaper, a panel or other node outside every window never takes a hit from a
    /// node that gives way.
    #[must_use]
    pub fn hit_test_where(&self, point: PointF, accept: &dyn Fn(NodeId) -> bool) -> Option<Hit> {
        if !point.is_finite() {
            return None;
        }
        let mut pick = YieldingPick::new();
        for root in self.roots.iter().rev() {
            self.hit_walk(*root, &Mat4::IDENTITY, point, accept, &mut pick);
        }
        pick.chosen().map(|(_, hit)| hit)
    }

    /// Whether some output has damage waiting: [`Scene::take_damage`] would return something. Damage that lies off every
    /// output is none.
    #[must_use]
    pub fn damage_pending(&self) -> bool {
        self.outputs.iter().any(|(output, rect)| {
            self.full.contains(output) || self.pending.iter().any(|pending| pending.intersection(*rect).is_some())
        })
    }

    /// Take the accumulated damage, clipped and merged per output.
    pub fn take_damage(&mut self) -> Damage {
        let mut outputs = Vec::new();
        for (output, rect) in &self.outputs {
            if self.full.contains(output) {
                outputs.push(OutputDamage {
                    output: *output,
                    rects: vec![*rect],
                    full: true,
                });
                continue;
            }
            let clipped: Vec<Rect> = self
                .pending
                .iter()
                .filter_map(|pending| pending.intersection(*rect))
                .collect();
            let merged = merge_rects(clipped);
            if merged.len() > self.damage_rect_limit {
                outputs.push(OutputDamage {
                    output: *output,
                    rects: vec![*rect],
                    full: true,
                });
            } else if !merged.is_empty() {
                outputs.push(OutputDamage {
                    output: *output,
                    rects: merged,
                    full: false,
                });
            }
        }
        self.pending.clear();
        self.full.clear();
        Damage { outputs }
    }

    /// Apply a mutation while recording the projected bounds before and after. The node is [`OwnChange::Drawn`].
    fn change(&mut self, id: NodeId, apply: impl FnOnce(&mut Node)) {
        self.change_within(id, id, OwnChange::Drawn, apply);
    }

    /// Give a node `transform`, as [`Scene::change`] does. A transform that differs from the node's only in its placement
    /// (`base`) leaves what the node's subtree draws, seen from the node, as it was: the node is [`OwnChange::Placed`].
    fn change_transform(&mut self, id: NodeId, transform: VisualTransform) {
        let held = self.nodes[&id].transform;
        let placed = held != transform
            && VisualTransform {
                base: held.base,
                ..transform
            } == held;
        let own = if placed { OwnChange::Placed } else { OwnChange::Drawn };
        self.change_within(id, id, own, |node| node.transform = transform);
    }

    /// Apply a mutation of node `id` while recording the projected bounds before and after of the whole subtree of `root`,
    /// an ancestor of `id` whose own bounds the mutation changes too. `own` is what changed of `id` itself; the nodes
    /// below it only moved with it.
    fn change_within(&mut self, root: NodeId, id: NodeId, own: OwnChange, apply: impl FnOnce(&mut Node)) {
        let scope = self.subtree_ids(root);
        let before: Vec<DamageSample> = scope.iter().filter_map(|node| self.sample(*node)).collect();
        {
            let node = self.nodes.get_mut(&id).expect("caller checked the node exists");
            apply(node);
        }
        let after: Vec<DamageSample> = scope.iter().filter_map(|node| self.sample(*node)).collect();
        for sample in before.into_iter().chain(after) {
            self.push_sample(sample);
        }
        self.dirty.extend(scope);
        self.dirty.extend(self.ancestors(id));
        self.own_change(id, own);
    }

    /// Notes `change` of node `id` itself, keeping [`OwnChange::Drawn`] over [`OwnChange::Placed`].
    fn own_change(&mut self, id: NodeId, change: OwnChange) {
        let held = self.own_changes.entry(id).or_insert(change);
        *held = (*held).max(change);
    }

    /// The node and every descendant, in paint order.
    fn subtree_ids(&self, id: NodeId) -> Vec<NodeId> {
        let mut ids = Vec::new();
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            let Some(node) = self.nodes.get(&current) else {
                continue;
            };
            ids.push(current);
            stack.extend(node.children.iter().rev().copied());
        }
        ids
    }

    /// Every ancestor of a node, excluding the node.
    fn ancestors(&self, id: NodeId) -> BTreeSet<NodeId> {
        let mut ancestors = BTreeSet::new();
        let mut current = self.nodes.get(&id).and_then(Node::parent);
        while let Some(ancestor) = current {
            if !ancestors.insert(ancestor) {
                break;
            }
            current = self.nodes.get(&ancestor).and_then(Node::parent);
        }
        ancestors
    }

    /// The matrix that maps a node's local plane into output space, before the
    /// perspective divide. `None` for a missing node.
    pub fn world_matrix(&self, id: NodeId) -> Option<Mat4> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        while let Some(node_id) = current {
            let Some(node) = self.nodes.get(&node_id) else {
                break;
            };
            chain.push(node);
            current = node.parent;
        }
        if chain.is_empty() {
            return None;
        }
        let mut frame = Mat4::IDENTITY;
        let mut world = Mat4::IDENTITY;
        for node in chain.iter().rev() {
            world = frame.mul(&node.local_matrix());
            frame = world.mul(&node.content_matrix());
        }
        Some(world)
    }

    /// The point `point` of the output plane in the local plane of node `id`, wherever it lies, outside the node's
    /// rectangle as well: a pointer that holds a node through a drag is told where it is relative to the node however
    /// far it has gone. `None` for a missing node, a point that is not finite and a plane seen edge-on or from behind.
    #[must_use]
    pub fn local_point(&self, id: NodeId, point: PointF) -> Option<PointF> {
        if !point.is_finite() {
            return None;
        }
        let world = self.world_matrix(id)?;
        locate(&world, point).map(|(local, _)| local)
    }

    /// The matrix that maps `id`'s local plane into `root`'s local plane, where `root`
    /// is the world of its subtree: `root`'s own transform is not applied, but its
    /// content matrix places its children. `None` when `id` is missing or is neither
    /// `root` nor below it.
    pub fn subtree_matrix(&self, root: NodeId, id: NodeId) -> Option<Mat4> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        while let Some(node_id) = current {
            let node = self.nodes.get(&node_id)?;
            chain.push((node_id, node));
            if node_id == root {
                break;
            }
            current = node.parent;
        }
        if chain.last().map(|(node_id, _)| *node_id) != Some(root) {
            return None;
        }
        let mut frame = Mat4::IDENTITY;
        let mut world = Mat4::IDENTITY;
        for (node_id, node) in chain.iter().rev() {
            world = if *node_id == root {
                Mat4::IDENTITY
            } else {
                frame.mul(&node.local_matrix())
            };
            frame = world.mul(&node.content_matrix());
        }
        Some(world)
    }

    /// A node's current projected damage bounds, and whether it is drawn flat.
    fn sample(&self, id: NodeId) -> Option<DamageSample> {
        let world = self.world_matrix(id)?;
        let node = self.nodes.get(&id)?;
        Some(DamageSample {
            rect: project_bounds(&world, self.visual_area(id, node)).map(|bounds| bounds.to_pixel()),
            affine: world.m[3] == [0.0, 0.0, 0.0, 1.0],
        })
    }

    /// Record one node's damage: exact bounds for a flat node, the outputs it
    /// touches for a node under perspective, and every output when a corner lies
    /// behind the eye.
    fn push_sample(&mut self, sample: DamageSample) {
        match (sample.rect, sample.affine) {
            (None, _) => self.full.extend(self.outputs.keys().copied()),
            (Some(rect), true) => self.pending.push(rect),
            (Some(rect), false) => {
                for (output, output_rect) in &self.outputs {
                    if output_rect.intersection(rect).is_some() {
                        self.full.insert(*output);
                    }
                }
            }
        }
    }

    /// Visit a node and its descendants, topmost first, offering each hit to `pick`.
    /// A candidate replaces the current hit only when strictly nearer, so an equal
    /// depth goes to the topmost node in paint order.
    fn hit_walk(
        &self,
        id: NodeId,
        frame: &Mat4,
        point: PointF,
        accept: &dyn Fn(NodeId) -> bool,
        pick: &mut YieldingPick<(f64, Hit)>,
    ) {
        let Some(node) = self.nodes.get(&id) else {
            return;
        };
        if !node.visible() {
            return;
        }
        let world = frame.mul(&node.local_matrix());
        let child_frame = world.mul(&node.content_matrix());
        let own = locate(&world, point);
        // A clipping node passes no hit to its subtree from outside its rectangle.
        let inside = own.is_some_and(|(local, _)| contains_point(node.bounds, local));
        if node.clip && !inside {
            return;
        }
        for child in node.children.iter().rev() {
            self.hit_walk(*child, &child_frame, point, accept, pick);
        }
        let Some((local, depth)) = own else {
            return;
        };
        // An input-unset or refused node passes the hit through to what lies under it.
        let hittable =
            contains_point(node.bounds, local) || node.hit_extent.is_some_and(|extent| contains_point(extent, local));
        if !node.input || !hittable || !accept(id) {
            return;
        }
        pick.offer(self, id, (depth, Hit { node: id, local }), |new, old| new.0 > old.0);
    }
}

/// A pick at one point under the rule of `yield_to_windows` (see [`Scene::hit_test_where`]): it keeps the candidate the
/// stacking order puts on top, the topmost one that does not give way to windows, and whether a window part was offered.
/// The main screen's pick and a View's pick ([`Scene::takes_hit_at`]) both choose through it, so they follow one rule.
#[derive(Clone, Copy, Debug)]
pub struct YieldingPick<T> {
    top: Option<(T, bool)>,
    plain: Option<T>,
    window: bool,
}

impl<T: Copy> Default for YieldingPick<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy> YieldingPick<T> {
    /// A pick that has been offered nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            top: None,
            plain: None,
            window: false,
        }
    }

    /// Offers `candidate`, a hit on `node` that takes input there and that the caller admits. `over` says whether a candidate
    /// is stacked over one offered before it.
    pub fn offer(&mut self, scene: &Scene, node: NodeId, candidate: T, over: impl Fn(&T, &T) -> bool) {
        let yields = scene.yields_to_windows(node);
        if self.top.as_ref().is_none_or(|(top, _)| over(&candidate, top)) {
            self.top = Some((candidate, yields));
        }
        if yields {
            return;
        }
        if self.plain.as_ref().is_none_or(|plain| over(&candidate, plain)) {
            self.plain = Some(candidate);
        }
        self.window |= scene.is_window_part(node);
    }

    /// The hit: the topmost candidate, or, when it gives way to windows and a window part was offered, the topmost one that
    /// does not give way.
    #[must_use]
    pub fn chosen(self) -> Option<T> {
        match self.top {
            Some((_, true)) if self.window => self.plain,
            top => top.map(|(candidate, _)| candidate),
        }
    }
}

/// Whether a continuous point lies inside a pixel rectangle, far edges excluded.
fn contains_point(rect: Rect, point: PointF) -> bool {
    let bounds = rect.to_f64();
    point.x >= bounds.x && point.y >= bounds.y && point.x < bounds.right() && point.y < bounds.bottom()
}

/// Map a point on the output plane into a node's local plane.
///
/// Returns the local point and its depth, or `None` when the point lies behind
/// the eye or the plane is edge-on. The depth is `Z / W`, so a nearer point has
/// the larger depth.
fn locate(world: &Mat4, point: PointF) -> Option<(PointF, f64)> {
    let m = world.m;
    let h = [
        [m[0][0], m[0][1], m[0][3]],
        [m[1][0], m[1][1], m[1][3]],
        [m[3][0], m[3][1], m[3][3]],
    ];
    let det = det3(h);
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let p = [point.x, point.y, 1.0];
    let column = |index: usize| {
        let mut replaced = h;
        for (row, values) in replaced.iter_mut().enumerate() {
            values[index] = p[row];
        }
        det3(replaced)
    };
    let (d0, d1, d2) = (column(0), column(1), column(2));
    // Cramer's rule: the point's homogeneous weight is `d2 / det`, which must be
    // positive for the point to lie in front of the eye.
    if d2 / det <= 0.0 {
        return None;
    }
    let u = d0 / d2;
    let v = d1 / d2;
    let depth = (m[2][0] * d0 + m[2][1] * d1 + m[2][3] * d2) / det;
    if !(u.is_finite() && v.is_finite() && depth.is_finite()) {
        return None;
    }
    Some((PointF { x: u, y: v }, depth))
}

/// Determinant of a 3x3 matrix, by cofactor expansion along the first row.
fn det3(a: [[f64; 3]; 3]) -> f64 {
    a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
}

/// The bounding box of a rectangle's corners after projection, or `None` when a
/// corner lies behind the eye, where the projected box is not meaningful.
fn project_bounds(world: &Mat4, rect: RectF) -> Option<RectF> {
    let corners = [
        (rect.x, rect.y),
        (rect.right(), rect.y),
        (rect.x, rect.bottom()),
        (rect.right(), rect.bottom()),
    ];
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (x, y) in corners {
        let [sx, sy, _, w] = world.apply([x, y, 0.0, 1.0]);
        if w.is_nan() || w <= 0.0 {
            return None;
        }
        let (px, py) = (sx / w, sy / w);
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    Some(RectF {
        x: min_x,
        y: min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    })
}

/// `rect` cut to `clip` when there is one, or `None` when nothing of it is left: the rectangle has no area, or lies outside the clip.
fn clipped(clip: Option<RectF>, rect: RectF) -> Option<RectF> {
    let (left, top, right, bottom) = match clip {
        Some(clip) => (
            rect.x.max(clip.x),
            rect.y.max(clip.y),
            rect.right().min(clip.right()),
            rect.bottom().min(clip.bottom()),
        ),
        None => (rect.x, rect.y, rect.right(), rect.bottom()),
    };
    (right > left && bottom > top).then(|| RectF::new(left, top, right - left, bottom - top))
}

/// The index a child lands at: `None` means last, and an index past `len` is refused.
fn child_index(index: Option<usize>, len: usize) -> Result<usize, SceneError> {
    let index = index.unwrap_or(len);
    if index > len {
        return Err(SceneError::IndexOutOfRange { index, len });
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::{Border, FilterParams, Pass, Shadow};

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect::new(x, y, width, height)
    }

    fn scene_with_output() -> Scene {
        let mut scene = Scene::new();
        scene.set_output(OutputId::new(0), rect(0, 0, 1920, 1080));
        scene
    }

    fn damage_covers(scene: &mut Scene, expected: Rect) -> bool {
        let damage = scene.take_damage();
        damage
            .outputs
            .iter()
            .any(|entry| entry.output == OutputId::new(0) && entry.covers(expected))
    }

    #[test]
    fn damage_covers_a_child_of_a_transformed_parent() {
        let mut scene = scene_with_output();
        let parent = NodeId::new(1);
        let child = NodeId::new(2);
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 400, 300)))
            .expect("parent");
        // The child sits below and right of the parent's centre, so scaling the
        // parent by two moves it outwards while keeping it on the output.
        let mut spec = NodeSpec::new(rect(200, 150, 100, 100));
        spec.parent = Some(parent);
        scene.insert(child, spec).expect("child");
        scene.take_damage();
        // The parent scales by two about its centre, so the child's projection is
        // not the rectangle it was born with.
        let transform = VisualTransform {
            base: gnoblin_types::Transform::scaled(2.0, 2.0),
            ..VisualTransform::IDENTITY
        };
        scene.set_transform(parent, transform).expect("2D transform");
        let expected = scene.absolute_bounds(child).expect("projected");
        // Scaling about the parent's centre pushes the child's edges outwards,
        // so the projected rectangle is not the local one.
        assert_eq!(expected, rect(200, 150, 200, 200));
        assert!(damage_covers(&mut scene, expected));
    }

    #[test]
    fn damage_covers_where_a_node_was_before_it_moved() {
        let mut scene = scene_with_output();
        let node = NodeId::new(1);
        scene.insert(node, NodeSpec::new(rect(0, 0, 100, 100))).expect("node");
        scene.take_damage();
        let transform = VisualTransform {
            base: gnoblin_types::Transform::translate(500.0, 400.0),
            ..VisualTransform::IDENTITY
        };
        scene.set_transform(node, transform).expect("2D transform");
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert!(output.covers(rect(0, 0, 100, 100)));
        assert!(output.covers(rect(500, 400, 100, 100)));
    }

    #[test]
    fn damage_off_every_output_is_not_pending() {
        let mut scene = scene_with_output();
        scene.take_damage();
        assert!(!scene.damage_pending(), "nothing changed since the last frame");
        scene.damage_rect(rect(2000, 0, 10, 10));
        assert!(!scene.damage_pending(), "damage right of the output");
        scene.damage_rect(rect(1915, 0, 10, 10));
        assert!(scene.damage_pending(), "damage that reaches the output");
        scene.take_damage();
        assert!(!scene.damage_pending(), "taken");
        scene.damage_output(OutputId::new(0));
        assert!(scene.damage_pending(), "the whole output");
    }

    #[test]
    fn removing_a_node_damages_its_whole_subtree() {
        let mut scene = scene_with_output();
        let parent = NodeId::new(1);
        let child = NodeId::new(2);
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 200, 200)))
            .expect("parent");
        let mut spec = NodeSpec::new(rect(300, 300, 50, 50));
        spec.parent = Some(parent);
        scene.insert(child, spec).expect("child");
        scene.take_damage();
        scene.remove(parent).expect("removed");
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert!(output.covers(rect(0, 0, 200, 200)));
        assert!(output.covers(rect(300, 300, 50, 50)));
    }

    #[test]
    fn the_damage_cap_degrades_to_full_output_instead_of_dropping_rectangles() {
        let mut scene = scene_with_output();
        scene.set_damage_rect_limit(2);
        for index in 0..6 {
            let node = NodeId::new(index);
            let mut spec = NodeSpec::new(rect(0, 0, 10, 10));
            spec.transform.base.offset = Vec3::new(index as f64 * 200.0, 10.0, 0.0);
            scene.insert(node, spec).expect("node");
        }
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert!(output.full);
        assert_eq!(output.rects, vec![rect(0, 0, 1920, 1080)]);
    }

    #[test]
    fn a_depth_transform_is_accepted_and_stored() {
        let mut scene = Scene::new();
        let mut spec = NodeSpec::new(rect(0, 0, 10, 10));
        spec.transform.base.depth = 1.0;
        scene.insert(NodeId::new(1), spec.clone()).expect("depth is accepted");
        assert_eq!(scene.transform(NodeId::new(1)), Some(&spec.transform));

        let node = NodeId::new(2);
        scene.insert(node, NodeSpec::new(rect(0, 0, 10, 10))).expect("node");
        let transform = VisualTransform {
            base: gnoblin_types::Transform {
                rotation: Vec3::new(5.0_f64.to_radians(), 0.0, 0.0),
                ..gnoblin_types::Transform::IDENTITY
            },
            ..VisualTransform::IDENTITY
        };
        scene.set_transform(node, transform).expect("rotation is accepted");
        assert_eq!(scene.transform(node), Some(&transform));
    }

    #[test]
    fn a_depth_property_write_is_stored() {
        let mut scene = Scene::new();
        let node = NodeId::new(1);
        scene.insert(node, NodeSpec::new(rect(0, 0, 10, 10))).expect("node");
        scene
            .set_property(node, VisualProperty::OffsetZ, PropertyValue::number(4.0))
            .expect("offset-z is accepted");
        assert_eq!(
            scene.property(node, VisualProperty::OffsetZ).expect("readable"),
            PropertyValue::number(4.0)
        );
    }

    #[test]
    fn a_perspective_space_is_accepted_and_a_bad_field_of_view_is_refused() {
        let mut scene = Scene::new();
        let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
        spec.kind = NodeKind::Space(Camera::perspective(60.0, 0.1, 100.0));
        scene.insert(NodeId::new(1), spec).expect("perspective is accepted");

        let mut bad = NodeSpec::new(rect(0, 0, 100, 100));
        bad.kind = NodeKind::Space(Camera::perspective(0.0, 0.1, 100.0));
        let error = scene.insert(NodeId::new(2), bad).expect_err("must refuse");
        assert!(matches!(error, SceneError::Camera(CameraError::FieldOfView { .. })));
        assert!(!scene.contains(NodeId::new(2)));
    }

    /// A `camera` node whose `projection` is `perspective` projects its children; a field of view it cannot draw, no height,
    /// another projection or another class leaves them flat.
    #[test]
    fn a_perspective_camera_node_is_a_space_for_its_children() {
        let (camera, child) = (NodeId::new(1), NodeId::new(2));
        let mut scene = Scene::new();
        scene
            .insert(camera, NodeSpec::new(rect(0, 0, 800, 600)))
            .expect("camera");
        let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
        spec.parent = Some(camera);
        scene.insert(child, spec).expect("child");
        let flat = Some(Projection::Orthographic);
        // Not a camera yet: the projection text alone changes nothing.
        scene
            .set_value(camera, "projection", TreeValue::Text("perspective".to_owned()))
            .expect("projection");
        assert_eq!(scene.projection_for(child), flat);
        scene.set_class(camera, Some("camera".to_owned())).expect("class");
        assert_eq!(
            scene.projection_for(child),
            Some(Camera::perspective(60.0, 0.1, 1000.0).projection),
            "the schema's defaults"
        );
        scene.set_value(camera, "fov", TreeValue::Double(40.0)).expect("fov");
        scene.set_value(camera, "far", TreeValue::Double(5000.0)).expect("far");
        assert_eq!(
            scene.projection_for(child),
            Some(Camera::perspective(40.0, 0.1, 5000.0).projection)
        );
        assert!(
            !scene.world_matrix(child).expect("a world matrix").is_planar(),
            "the child is drawn in perspective"
        );
        scene.set_value(camera, "fov", TreeValue::Double(180.0)).expect("fov");
        assert_eq!(scene.projection_for(child), flat, "a field of view it cannot draw");
        scene.set_value(camera, "fov", TreeValue::Double(40.0)).expect("fov");
        scene.set_bounds(camera, rect(0, 0, 800, 0)).expect("no height");
        assert_eq!(scene.projection_for(child), flat, "no height to fit");
        scene.set_bounds(camera, rect(0, 0, 800, 600)).expect("height again");
        assert_ne!(scene.projection_for(child), flat);
        scene
            .set_value(camera, "projection", TreeValue::Text("stereo".to_owned()))
            .expect("projection");
        assert_eq!(scene.projection_for(child), flat, "only perspective is a space");
        scene
            .set_value(camera, "projection", TreeValue::Text("perspective".to_owned()))
            .expect("projection");
        scene.set_class(camera, None).expect("class");
        assert_eq!(scene.projection_for(child), flat, "no longer a camera");
    }

    /// A resize handle that reaches 20 pixels left of the top window, over a gap of 4 pixels and the edge of the window beside
    /// it: with `yield_to_windows` the neighbour's content and its titlebar take the hit, and the gap and the desktop under the
    /// handle stay the handle's.
    #[test]
    fn a_node_that_yields_to_windows_takes_a_hit_only_where_no_window_would() {
        let mut scene = Scene::new();
        let node = |scene: &mut Scene, id: u64, parent: Option<u64>, bounds: Rect, class: Option<&str>| {
            let mut spec = NodeSpec::new(bounds);
            spec.parent = parent.map(NodeId::new);
            scene.insert(NodeId::new(id), spec).expect("the node");
            scene
                .set_class(NodeId::new(id), class.map(str::to_owned))
                .expect("the class");
            NodeId::new(id)
        };
        let desktop = node(&mut scene, 1, None, rect(0, 0, 1000, 1000), None);
        let below = node(&mut scene, 2, Some(1), rect(0, 40, 300, 200), Some("window"));
        let titlebar = node(&mut scene, 3, Some(2), rect(0, 12, 300, 28), Some("buffer"));
        let _top = node(&mut scene, 4, Some(1), rect(304, 40, 300, 200), Some("window"));
        let handle = node(&mut scene, 5, Some(4), rect(284, 12, 20, 248), Some("buffer"));
        let hit = |scene: &Scene, x: f64, y: f64| scene.hit_test(PointF::new(x, y)).map(|hit| hit.node);

        assert_eq!(
            hit(&scene, 294.0, 100.0),
            Some(handle),
            "by stacking alone the handle is on top"
        );
        scene.set_yields_to_windows(handle, true).expect("yield");
        assert!(scene.is_window_part(titlebar) && !scene.is_window_part(handle) && !scene.is_window_part(desktop));
        assert_eq!(hit(&scene, 294.0, 100.0), Some(below), "the neighbour's content wins");
        assert_eq!(
            hit(&scene, 294.0, 20.0),
            Some(titlebar),
            "the neighbour's titlebar wins"
        );
        assert_eq!(hit(&scene, 302.0, 100.0), Some(handle), "the gap is the handle's");
        assert_eq!(hit(&scene, 294.0, 250.0), Some(handle), "the desktop does not win");
        assert_eq!(
            scene
                .hit_test_where(PointF::new(294.0, 100.0), &|node| node != below)
                .map(|hit| hit.node),
            Some(handle),
            "a window the pick refuses takes nothing from the handle"
        );
        scene.set_yields_to_windows(handle, false).expect("no yield");
        assert_eq!(
            hit(&scene, 294.0, 100.0),
            Some(handle),
            "turned off, stacking decides again"
        );
    }

    #[test]
    fn a_duplicate_node_and_a_missing_parent_are_refused() {
        let mut scene = Scene::new();
        scene
            .insert(NodeId::new(1), NodeSpec::new(rect(0, 0, 10, 10)))
            .expect("first insert");
        assert_eq!(
            scene
                .insert(NodeId::new(1), NodeSpec::new(rect(0, 0, 10, 10)))
                .expect_err("duplicate"),
            SceneError::DuplicateNode(NodeId::new(1))
        );
        let mut spec = NodeSpec::new(rect(0, 0, 10, 10));
        spec.parent = Some(NodeId::new(9));
        assert_eq!(
            scene.insert(NodeId::new(2), spec).expect_err("missing parent"),
            SceneError::UnknownParent(NodeId::new(9))
        );
    }

    #[test]
    fn a_non_finite_transform_is_refused() {
        let mut scene = Scene::new();
        let mut spec = NodeSpec::new(rect(0, 0, 10, 10));
        spec.transform.opacity = f32::NAN;
        let error = scene.insert(NodeId::new(1), spec).expect_err("must refuse");
        assert!(matches!(error, SceneError::NonFinite { .. }));
    }

    #[test]
    fn hit_testing_goes_through_the_inverse_transform() {
        let mut scene = Scene::new();
        let parent = NodeId::new(1);
        let child = NodeId::new(2);
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 200, 200)))
            .expect("parent");
        let mut spec = NodeSpec::new(rect(0, 0, 100, 50));
        spec.parent = Some(parent);
        spec.transform.base.offset = Vec3::new(50.0, 25.0, 0.0);
        scene.insert(child, spec).expect("child");
        // Inside the child's transformed rectangle.
        let hit = scene.hit_test(PointF::new(75.0, 40.0)).expect("hit");
        assert_eq!(hit.node, child);
        assert!((hit.local.x - 25.0).abs() < 1e-9);
        assert!((hit.local.y - 15.0).abs() < 1e-9);
        // A point inside the parent but outside the child selects the parent.
        let hit = scene.hit_test(PointF::new(190.0, 190.0)).expect("hit");
        assert_eq!(hit.node, parent);
        // Outside every node, no hit.
        assert_eq!(scene.hit_test(PointF::new(1000.0, 1000.0)), None);
    }

    #[test]
    fn a_rotated_parent_is_hit_through_the_inverse_rotation() {
        let mut scene = Scene::new();
        let node = NodeId::new(1);
        let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
        spec.transform.base.rotation = Vec3::new(0.0, 0.0, std::f64::consts::FRAC_PI_2);
        scene.insert(node, spec).expect("node");
        // A 100x100 square rotated 90 degrees about its centre still occupies
        // 0..100, so a point at the centre hits it and one just outside misses.
        assert!(scene.hit_test(PointF::new(50.0, 50.0)).is_some());
        assert_eq!(scene.hit_test(PointF::new(140.0, 50.0)), None);
    }

    #[test]
    fn a_held_node_and_its_subtree_are_neither_drawn_nor_hit_and_its_visible_is_untouched() {
        let mut scene = scene_with_output();
        let parent = NodeId::new(1);
        let child = NodeId::new(2);
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 200, 200)))
            .expect("parent");
        let mut spec = NodeSpec::new(rect(0, 0, 100, 100));
        spec.parent = Some(parent);
        scene.insert(child, spec).expect("child");
        assert!(
            damage_covers(&mut scene, rect(0, 0, 200, 200)),
            "the new node's damage is taken"
        );
        scene.set_held(parent, true).expect("held");
        assert!(
            !scene.drawn(parent) && !scene.drawn(child),
            "a held node's subtree is not drawn"
        );
        assert_eq!(scene.hit_test(PointF::new(50.0, 50.0)), None, "nor hit");
        assert_eq!(
            scene.subtree_extent(parent),
            Some(rect(0, 0, 200, 200)),
            "the node's own extent is what it would show"
        );
        assert!(
            damage_covers(&mut scene, rect(0, 0, 200, 200)),
            "holding a node damages where it was"
        );
        scene.set_visible(parent, true).expect("shown");
        assert!(!scene.drawn(parent), "a node the plugin shows is still held");
        scene.set_held(parent, false).expect("let go");
        assert!(scene.drawn(child), "let go, the subtree is drawn");
        assert_eq!(scene.hit_test(PointF::new(50.0, 50.0)).map(|hit| hit.node), Some(child));
        assert!(
            damage_covers(&mut scene, rect(0, 0, 200, 200)),
            "and damages where it appears"
        );
    }

    #[test]
    fn a_reorder_damages_every_sibling_whose_paint_order_changed() {
        let mut scene = scene_with_output();
        let parent = NodeId::new(1);
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 400, 400)))
            .expect("parent");
        let mut first = NodeSpec::new(rect(0, 0, 100, 100));
        first.parent = Some(parent);
        scene.insert(NodeId::new(2), first).expect("first");
        let mut second = NodeSpec::new(rect(50, 50, 100, 100));
        second.parent = Some(parent);
        scene.insert(NodeId::new(3), second).expect("second");
        scene.take_damage();
        scene
            .set_order(Some(parent), &[NodeId::new(3), NodeId::new(2)])
            .expect("reordered");
        assert_eq!(scene.children(parent), Some(&[NodeId::new(3), NodeId::new(2)][..]));
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert!(output.covers(rect(0, 0, 100, 100)));
        assert!(output.covers(rect(50, 50, 100, 100)));
    }

    #[test]
    fn a_batch_reorder_damages_each_sibling_it_passed() {
        let mut scene = scene_with_output();
        let parent = NodeId::new(1);
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 400, 400)))
            .expect("parent");
        for (id, x) in [(2, 0), (3, 120), (4, 240)] {
            let mut child = NodeSpec::new(rect(x, 0, 100, 100));
            child.parent = Some(parent);
            scene.insert(NodeId::new(id), child).expect("child");
        }
        scene.take_damage();
        scene
            .set_order(Some(parent), &[NodeId::new(4), NodeId::new(3), NodeId::new(2)])
            .expect("reordered");
        assert_eq!(
            scene.children(parent),
            Some(&[NodeId::new(4), NodeId::new(3), NodeId::new(2)][..])
        );
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        for x in [0, 120, 240] {
            assert!(output.covers(rect(x, 0, 100, 100)));
        }
    }

    #[test]
    fn a_reorder_that_is_not_a_permutation_changes_nothing() {
        let mut scene = scene_with_output();
        let first = NodeId::new(1);
        let second = NodeId::new(2);
        scene.insert(first, NodeSpec::new(rect(0, 0, 100, 100))).expect("first");
        scene
            .insert(second, NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("second");
        assert_eq!(
            scene.set_order(None, &[first]),
            Err(SceneError::NotAPermutation { parent: None })
        );
        assert_eq!(scene.roots, vec![first, second]);
    }

    #[test]
    fn an_effect_change_damages_the_padding_a_shadow_draws_outside_the_bounds() {
        let mut scene = scene_with_output();
        let node = NodeId::new(1);
        scene
            .insert(node, NodeSpec::new(rect(100, 100, 100, 100)))
            .expect("node");
        scene.take_damage();
        let mut effects = Effects::new();
        effects
            .push(Pass::Shadow(Shadow {
                offset: Vec3::new(20.0, 20.0, 0.0),
                blur: 10.0,
                spread: 0.0,
                opacity: 0.5,
                color: gnoblin_types::Color::BLACK,
                frame: false,
                inset: false,
            }))
            .expect("shadow");
        scene.set_effects(node, effects).expect("effects");
        assert_eq!(scene.absolute_bounds(node), Some(rect(100, 100, 130, 130)));
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert!(output.covers(rect(100, 100, 130, 130)));
    }

    #[test]
    fn a_damaged_part_of_a_node_damages_that_part_alone_unless_a_pass_reads_around_it() {
        let mut scene = scene_with_output();
        let parent = NodeId::new(1);
        let node = NodeId::new(2);
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 1000, 1000)))
            .expect("parent");
        let mut spec = NodeSpec::new(rect(100, 100, 400, 300));
        spec.parent = Some(parent);
        spec.transform.base = gnoblin_types::Transform::translate(50.0, 0.0);
        scene.insert(node, spec).expect("node");
        // A drop shadow draws from the node's shape, so it does not widen a part of the pixels.
        let mut effects = Effects::new();
        effects
            .push(Pass::Shadow(Shadow {
                offset: Vec3::new(0.0, 4.0, 0.0),
                blur: 20.0,
                spread: 0.0,
                opacity: 0.5,
                color: gnoblin_types::Color::BLACK,
                frame: false,
                inset: false,
            }))
            .expect("shadow");
        scene.set_effects(node, effects).expect("effects");
        scene.take_damage();
        let part = RectF::new(110.5, 120.0, 10.0, 10.0);
        assert!(scene.damage_part(node, &[part, RectF::EMPTY]));
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert_eq!(
            output.rects,
            vec![rect(160, 120, 11, 10)],
            "the part, moved with the node, whole pixels"
        );
        // A blur on an ancestor reads around the part: the caller damages the whole node.
        let mut blur = Effects::new();
        blur.push(Pass::Filter(FilterParams {
            blur: 4.0,
            ..FilterParams::IDENTITY
        }))
        .expect("filter");
        scene.set_effects(parent, blur).expect("effects");
        scene.take_damage();
        assert!(!scene.damage_part(node, &[part]));
        assert!(scene.take_damage().outputs.is_empty(), "a refused part damages nothing");
        assert!(!scene.damage_part(NodeId::new(9), &[part]));
    }

    /// A window at (100, 100) 200 by 200 with a 28 pixel titlebar child above its content.
    fn decorated_window(scene: &mut Scene) -> NodeId {
        let window = NodeId::new(1);
        scene
            .insert(window, NodeSpec::new(rect(0, 0, 200, 200)))
            .expect("window");
        scene
            .set_transform(
                window,
                VisualTransform {
                    base: gnoblin_types::Transform::translate(100.0, 100.0),
                    ..VisualTransform::IDENTITY
                },
            )
            .expect("placed");
        scene.set_class(window, Some("window".to_owned())).expect("class");
        let mut bar = NodeSpec::new(rect(0, -28, 200, 28));
        bar.parent = Some(window);
        scene.insert(NodeId::new(2), bar).expect("titlebar");
        scene.take_damage();
        window
    }

    fn shadow_of(frame: bool) -> Effects {
        let mut effects = Effects::new();
        effects
            .push(Pass::Shadow(Shadow {
                offset: Vec3::ZERO,
                blur: 10.0,
                spread: 0.0,
                opacity: 1.0,
                color: gnoblin_types::Color::BLACK,
                frame,
                inset: false,
            }))
            .expect("shadow");
        effects
    }

    #[test]
    fn a_frame_shadow_damages_the_room_the_titlebar_fills_and_a_content_shadow_does_not() {
        let mut scene = scene_with_output();
        let window = decorated_window(&mut scene);
        scene.set_effects(window, shadow_of(false)).expect("effects");
        assert_eq!(
            scene.absolute_bounds(window),
            Some(rect(90, 90, 220, 220)),
            "a content shadow is the content's padding"
        );
        scene.take_damage();
        scene.set_effects(window, shadow_of(true)).expect("effects");
        assert_eq!(
            scene.absolute_bounds(window),
            Some(rect(90, 62, 220, 248)),
            "a frame shadow reaches 10 pixels above the 28 pixel bar"
        );
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert!(output.covers(rect(90, 62, 220, 248)));
    }

    #[test]
    fn a_child_that_is_not_part_of_the_frame_does_not_widen_what_a_frame_shadow_reaches() {
        let mut scene = scene_with_output();
        let window = decorated_window(&mut scene);
        // A glow that reaches 40 pixels past the window on every side, in front of its content.
        let mut glow = NodeSpec::new(rect(-40, -40, 280, 280));
        glow.parent = Some(window);
        scene.insert(NodeId::new(3), glow).expect("glow");
        scene.set_effects(window, shadow_of(true)).expect("effects");
        assert_eq!(
            scene.framed(NodeId::new(3)),
            Some(true),
            "a node is part of the frame until it is set"
        );
        assert_eq!(
            scene.absolute_bounds(window),
            Some(rect(50, 50, 300, 300)),
            "a framed glow is part of the frame: the shadow reaches 10 pixels past it"
        );
        scene.take_damage();
        scene.set_framed(NodeId::new(3), false).expect("framed");
        assert_eq!(
            scene.absolute_bounds(window),
            Some(rect(90, 62, 220, 248)),
            "a layer that is not part of the frame leaves the shadow where the bar puts it"
        );
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("the change is damage");
        assert!(
            output.covers(rect(50, 50, 300, 300)),
            "what the glow stopped widening is repainted"
        );
        scene.set_framed(NodeId::new(3), false).expect("framed again");
        assert!(
            scene.take_damage().for_output(OutputId::new(0)).is_none(),
            "a flag that did not change damages nothing"
        );
        assert_eq!(scene.framed(NodeId::new(99)), None);
        assert_eq!(
            scene.set_framed(NodeId::new(99), false),
            Err(SceneError::UnknownNode(NodeId::new(99)))
        );
    }

    #[test]
    fn a_border_damages_the_frame_it_runs_along() {
        let mut scene = scene_with_output();
        let window = decorated_window(&mut scene);
        let mut effects = Effects::new();
        effects
            .push(Pass::Border(Border {
                width: 2.0,
                offset: 1.0,
                inset: false,
                color: gnoblin_types::Color::WHITE,
            }))
            .expect("border");
        scene.set_effects(window, effects).expect("effects");
        assert_eq!(
            scene.absolute_bounds(window),
            Some(rect(97, 69, 206, 234)),
            "the stroke reaches 3 pixels past the content and past the titlebar"
        );
    }

    #[test]
    fn a_node_that_is_not_a_window_keeps_its_own_padding() {
        let mut scene = scene_with_output();
        let window = decorated_window(&mut scene);
        scene.set_class(window, Some("buffer".to_owned())).expect("class");
        scene.set_effects(window, shadow_of(true)).expect("effects");
        assert_eq!(scene.absolute_bounds(window), Some(rect(90, 90, 220, 220)));
    }

    #[test]
    fn a_perspective_camera_falls_back_to_full_damage() {
        // The scene accepts a perspective camera, so this state is built
        // directly to pin the damage branch on its own terms: a projected bound
        // under perspective is not the node's rectangle, so the whole output is
        // redrawn.
        let mut scene = scene_with_output();
        let space = NodeId::new(1);
        let node = NodeId::new(2);
        scene.nodes.insert(
            space,
            Node {
                parent: None,
                children: vec![node],
                bounds: rect(0, 0, 1920, 1080),
                transform: VisualTransform::IDENTITY,
                effects: Effects::new(),
                kind: NodeKind::Space(Camera::perspective(60.0, 0.1, 100.0)),
                visible: true,
                clip: false,
                input: true,
                yields: false,
                hit_extent: None,
                draw_extent: None,
                mesh: None,
                behind: false,
                framed: true,
                held: false,
                band: Band::Normal,
                owner: Actor::Compositor,
                parented_by: None,
                class: None,
                values: BTreeMap::new(),
                content_revision: 0,
                pixels: None,
            },
        );
        scene.roots.push(space);
        scene.nodes.insert(
            node,
            Node {
                parent: Some(space),
                children: Vec::new(),
                bounds: rect(0, 0, 100, 100),
                transform: VisualTransform::IDENTITY,
                effects: Effects::new(),
                kind: NodeKind::Visual,
                visible: true,
                clip: false,
                input: true,
                yields: false,
                hit_extent: None,
                draw_extent: None,
                mesh: None,
                behind: false,
                framed: true,
                held: false,
                band: Band::Normal,
                owner: Actor::Compositor,
                parented_by: Some(Actor::Compositor),
                class: None,
                values: BTreeMap::new(),
                content_revision: 0,
                pixels: None,
            },
        );
        scene.dirty.clear();
        scene.pending.clear();
        scene
            .set_property(node, VisualProperty::Opacity, PropertyValue::number(0.5))
            .expect("opacity");
        let damage = scene.take_damage();
        let output = damage.for_output(OutputId::new(0)).expect("output damage");
        assert!(output.full, "a perspective projection degrades to full damage");
        assert_eq!(output.rects, vec![rect(0, 0, 1920, 1080)]);
    }

    #[test]
    fn the_dirty_set_names_the_node_its_descendants_and_its_ancestors() {
        let mut scene = Scene::new();
        scene
            .insert(NodeId::new(1), NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("root");
        let mut spec = NodeSpec::new(rect(0, 0, 50, 50));
        spec.parent = Some(NodeId::new(1));
        scene.insert(NodeId::new(2), spec).expect("child");
        scene.take_dirty();
        scene
            .set_property(NodeId::new(2), VisualProperty::Opacity, PropertyValue::number(0.5))
            .expect("opacity");
        let dirty = scene.take_dirty();
        assert!(dirty.contains(&NodeId::new(1)));
        assert!(dirty.contains(&NodeId::new(2)));
        assert!(scene.take_dirty().is_empty());
    }

    #[test]
    fn a_move_is_a_change_of_the_node_itself_alone_and_of_its_placement_alone() {
        let (holder, child, grandchild) = (NodeId::new(1), NodeId::new(2), NodeId::new(3));
        let mut scene = Scene::new();
        scene
            .insert(holder, NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("the holder");
        for (id, parent) in [(child, holder), (grandchild, child)] {
            let mut spec = NodeSpec::new(rect(0, 0, 50, 50));
            spec.parent = Some(parent);
            scene.insert(id, spec).expect("a node below");
        }
        assert_eq!(
            scene.take_own_changes(),
            BTreeMap::from([
                (holder, OwnChange::Drawn),
                (child, OwnChange::Drawn),
                (grandchild, OwnChange::Drawn)
            ]),
            "a new node is drawn, and so are its parent's children"
        );
        for (property, value) in [
            (VisualProperty::OffsetX, 40.0),
            (VisualProperty::RotationY, 0.5),
            (VisualProperty::Scale, 0.5),
        ] {
            scene
                .set_property(holder, property, PropertyValue::number(value))
                .expect("the holder moves");
        }
        assert!(scene.take_dirty().contains(&grandchild), "what moved with it is dirty");
        assert_eq!(
            scene.take_own_changes(),
            BTreeMap::from([(holder, OwnChange::Placed)]),
            "the nodes below only moved with the holder"
        );
        scene
            .set_property(child, VisualProperty::OffsetX, PropertyValue::number(5.0))
            .expect("the child moves");
        scene
            .set_property(child, VisualProperty::Opacity, PropertyValue::number(0.5))
            .expect("the child fades");
        assert_eq!(
            scene.take_own_changes(),
            BTreeMap::from([(child, OwnChange::Drawn)]),
            "a fade is more than a move, whichever came first"
        );
        let held = *scene.transform(grandchild).expect("the grandchild's transform");
        scene.set_transform(grandchild, held).expect("the same transform again");
        assert_eq!(
            scene.take_own_changes(),
            BTreeMap::from([(grandchild, OwnChange::Drawn)]),
            "a write of the transform a node holds is how a commit in place is told"
        );
        scene.remove(grandchild).expect("the grandchild goes");
        assert_eq!(
            scene.take_own_changes(),
            BTreeMap::from([(child, OwnChange::Drawn), (grandchild, OwnChange::Drawn)]),
            "the parent's children are not what they were"
        );
        assert!(scene.take_own_changes().is_empty());
    }

    #[test]
    fn a_reference_is_set_read_cleared_and_marks_its_node_dirty() {
        let mut scene = Scene::new();
        scene
            .insert(NodeId::new(1), NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("root");
        scene
            .insert(NodeId::new(2), NodeSpec::new(rect(0, 0, 50, 50)))
            .expect("view");
        scene.take_dirty();
        assert_eq!(scene.source(NodeId::new(2)), None);
        scene.set_source(NodeId::new(2), Some(NodeId::new(1))).expect("source");
        assert_eq!(scene.source(NodeId::new(2)), Some(NodeId::new(1)));
        assert!(scene.take_dirty().contains(&NodeId::new(2)));
        scene.set_camera(NodeId::new(2), Some(NodeId::new(1))).expect("camera");
        assert_eq!(scene.camera(NodeId::new(2)), Some(NodeId::new(1)));
        scene.set_source(NodeId::new(2), None).expect("clear");
        assert_eq!(scene.source(NodeId::new(2)), None);
        assert_eq!(scene.camera(NodeId::new(2)), Some(NodeId::new(1)));
        assert!(scene.set_source(NodeId::new(9), None).is_err());
    }

    /// A scene with a root (1) and a View (2) under it sourcing node 3, which holds node 5.
    fn view_scene() -> Scene {
        let mut scene = Scene::new();
        for id in [1, 2, 3, 5] {
            scene
                .insert(NodeId::new(id), NodeSpec::new(rect(0, 0, 50, 50)))
                .expect("a node");
        }
        scene
            .reparent(NodeId::new(2), Some(NodeId::new(1)))
            .expect("view under root");
        scene
            .reparent(NodeId::new(3), Some(NodeId::new(1)))
            .expect("source under root");
        scene
            .reparent(NodeId::new(5), Some(NodeId::new(3)))
            .expect("source child");
        scene.set_class(NodeId::new(2), Some("view".to_owned())).expect("class");
        scene.set_source(NodeId::new(2), Some(NodeId::new(3))).expect("source");
        scene
    }

    fn ids(values: &[u64]) -> BTreeSet<NodeId> {
        values.iter().map(|value| NodeId::new(*value)).collect()
    }

    #[test]
    fn a_visible_view_shows_its_source_subtree_and_a_hidden_one_shows_nothing() {
        let mut scene = view_scene();
        assert_eq!(scene.view_shown_nodes(), ids(&[3, 5]));
        scene.set_visible(NodeId::new(2), false).expect("hide the view");
        assert!(scene.view_shown_nodes().is_empty());
    }

    #[test]
    fn a_view_under_a_hidden_ancestor_shows_nothing() {
        let mut scene = view_scene();
        scene.set_visible(NodeId::new(1), false).expect("hide the root");
        assert!(scene.view_shown_nodes().is_empty());
    }

    #[test]
    fn a_view_at_zero_opacity_shows_nothing() {
        let mut scene = view_scene();
        let transform = VisualTransform {
            opacity: 0.0,
            ..VisualTransform::default()
        };
        scene.set_transform(NodeId::new(2), transform).expect("opacity");
        assert!(scene.view_shown_nodes().is_empty());
    }

    #[test]
    fn a_view_whose_source_is_gone_shows_nothing() {
        let mut scene = view_scene();
        scene.remove(NodeId::new(3)).expect("remove the source");
        assert!(scene.view_shown_nodes().is_empty());
    }

    #[test]
    fn a_view_inside_its_own_source_terminates_and_shows_nothing() {
        let mut scene = view_scene();
        scene
            .reparent(NodeId::new(2), Some(NodeId::new(5)))
            .expect("view under its source");
        assert!(scene.view_shown_nodes().is_empty());
        scene
            .set_source(NodeId::new(2), Some(NodeId::new(2)))
            .expect("self source");
        assert!(scene.view_shown_nodes().is_empty());
    }

    #[test]
    fn a_node_under_no_visible_view_is_not_shown() {
        let scene = view_scene();
        assert!(!scene.view_shown_nodes().contains(&NodeId::new(1)));
        assert!(!scene.view_shown_nodes().contains(&NodeId::new(2)));
    }

    #[test]
    fn a_marked_node_is_dirty_until_taken_and_an_unknown_one_is_refused() {
        let mut scene = Scene::new();
        scene
            .insert(NodeId::new(1), NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("root");
        scene.take_dirty();
        scene.mark_dirty(NodeId::new(1)).expect("a node that exists");
        assert!(scene.take_dirty().contains(&NodeId::new(1)));
        assert!(scene.take_dirty().is_empty());
        assert!(scene.mark_dirty(NodeId::new(9)).is_err());
    }

    #[test]
    fn a_number_is_set_read_and_marks_its_node_dirty() {
        let mut scene = Scene::new();
        scene
            .insert(NodeId::new(1), NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("root");
        scene.take_dirty();
        assert_eq!(scene.number(NodeId::new(1), "near"), None);
        scene.set_number(NodeId::new(1), "near", 0.5).expect("near");
        assert_eq!(scene.number(NodeId::new(1), "near"), Some(0.5));
        assert!(scene.take_dirty().contains(&NodeId::new(1)));
    }

    #[test]
    fn a_background_pass_does_not_extend_the_bounds() {
        let mut scene = Scene::new();
        let node = NodeId::new(1);
        let mut spec = NodeSpec::new(rect(30, 40, 100, 100));
        spec.effects
            .push(Pass::Background {
                color: gnoblin_types::Color::new(0.0, 0.0, 0.0, 0.5),
            })
            .expect("background");
        scene.insert(node, spec).expect("node");
        assert_eq!(scene.absolute_bounds(node), Some(rect(30, 40, 100, 100)));
    }

    #[test]
    fn a_node_is_not_behind_its_parent_until_it_is_set() {
        let mut scene = scene_with_output();
        let (parent, child) = (NodeId::new(1), NodeId::new(2));
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("parent");
        let mut spec = NodeSpec::new(rect(0, 0, 50, 50));
        spec.parent = Some(parent);
        scene.insert(child, spec).expect("child");
        assert_eq!(scene.behind(child), Some(false));
        assert_eq!(scene.behind(NodeId::new(99)), None);
        assert_eq!(
            scene.set_behind(NodeId::new(99), true),
            Err(SceneError::UnknownNode(NodeId::new(99)))
        );
    }

    #[test]
    fn setting_behind_damages_the_subtree_once() {
        let mut scene = scene_with_output();
        let (parent, child) = (NodeId::new(1), NodeId::new(2));
        scene
            .insert(parent, NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("parent");
        let mut spec = NodeSpec::new(rect(0, 0, 50, 50));
        spec.parent = Some(parent);
        scene.insert(child, spec).expect("child");
        scene.take_damage();

        scene.set_behind(child, true).expect("behind");
        assert_eq!(scene.behind(child), Some(true));
        assert!(
            damage_covers(&mut scene, rect(0, 0, 50, 50)),
            "what is shown under the parent changes"
        );

        scene.set_behind(child, true).expect("behind again");
        assert!(
            scene.take_damage().for_output(OutputId::new(0)).is_none(),
            "a flag that did not change damages nothing"
        );
    }

    #[test]
    fn a_band_change_damages_the_subtree_once() {
        let mut scene = scene_with_output();
        let (parent, child) = (NodeId::new(1), NodeId::new(2));
        scene
            .insert_as(Actor::Plugin, parent, NodeSpec::new(rect(0, 0, 100, 100)))
            .expect("parent");
        let mut spec = NodeSpec::new(rect(0, 0, 50, 50));
        spec.parent = Some(parent);
        scene.insert_as(Actor::Plugin, child, spec).expect("child");
        scene.take_damage();
        assert!(!scene.has_bands());

        scene.set_band(parent, Band::Overlay).expect("band");
        assert!(scene.has_bands());
        assert!(
            damage_covers(&mut scene, rect(0, 0, 100, 100)),
            "what covers the node and its subtree changes"
        );

        scene.set_band(parent, Band::Overlay).expect("band again");
        assert!(
            scene.take_damage().for_output(OutputId::new(0)).is_none(),
            "a band that did not change damages nothing"
        );

        scene.set_band(parent, Band::Normal).expect("back to normal");
        assert!(!scene.has_bands(), "no node names a band any more");
        assert_eq!(
            scene.set_band(NodeId::new(99), Band::Top),
            Err(SceneError::UnknownNode(NodeId::new(99)))
        );
    }

    /// A node is drawn in the band of the nearest node at or above it that names one, up to the first node the
    /// compositor made: a window under a node at `Overlay` is `Normal`, and so is the plugin's node under that window
    /// until it names a band itself. A banded node that goes takes its band with it.
    #[test]
    fn a_node_is_in_the_band_of_the_nearest_plugin_node_above_it_that_names_one() {
        let mut scene = Scene::new();
        let root = NodeId::new(COMPOSITOR_ID_BASE | 1);
        scene.insert(root, NodeSpec::new(rect(0, 0, 400, 400))).expect("root");
        let under = |parent: NodeId| {
            let mut spec = NodeSpec::new(rect(0, 0, 10, 10));
            spec.parent = Some(parent);
            spec
        };
        let (group, leaf, window, frame, badge) = (
            NodeId::new(1),
            NodeId::new(2),
            NodeId::new(COMPOSITOR_ID_BASE | 2),
            NodeId::new(3),
            NodeId::new(4),
        );
        scene.insert_as(Actor::Plugin, group, under(root)).expect("group");
        scene.insert_as(Actor::Plugin, leaf, under(group)).expect("leaf");
        scene.insert(window, under(group)).expect("window");
        scene.insert_as(Actor::Plugin, frame, under(window)).expect("frame");
        scene.insert_as(Actor::Plugin, badge, under(window)).expect("badge");
        assert_eq!(scene.drawn_band(leaf), Band::Normal, "nothing names a band");

        scene.set_band(group, Band::Overlay).expect("group band");
        scene.set_band(badge, Band::Top).expect("badge band");
        assert_eq!(scene.drawn_band(group), Band::Overlay);
        assert_eq!(
            scene.drawn_band(leaf),
            Band::Overlay,
            "a node at normal takes its parent's band"
        );
        assert_eq!(
            scene.drawn_band(window),
            Band::Normal,
            "a window stays with the windows"
        );
        assert_eq!(scene.drawn_band(frame), Band::Normal, "the band stops at the window");
        assert_eq!(
            scene.drawn_band(badge),
            Band::Top,
            "a node under the window may name its own"
        );
        assert_eq!(scene.drawn_band(root), Band::Normal);
        assert_eq!(scene.drawn_band(NodeId::new(99)), Band::Normal, "an unknown node");

        scene.remove(group).expect("remove the group");
        assert!(!scene.has_bands(), "the removed nodes took their bands with them");
    }

    #[test]
    fn every_band_is_named_and_read_back_by_its_name() {
        for band in Band::ALL {
            assert_eq!(Band::from_name(band.name()), Some(band));
        }
        assert_eq!(Band::default(), Band::Normal);
        assert_eq!(Band::from_name("middle"), None);
        assert!(Band::Background < Band::Bottom && Band::Bottom < Band::Normal);
        assert!(Band::Normal < Band::Top && Band::Top < Band::Overlay);
    }

    // -- The extent of a subtree --------------------------------------------------------------------------------------

    /// A window at (100, 100) 200 by 200, the way the compositor places one, and the plugin's nodes under it.
    fn extent_window() -> (Scene, NodeId) {
        let mut scene = Scene::new();
        let window = NodeId::new(1);
        scene
            .insert(window, NodeSpec::new(rect(0, 0, 200, 200)))
            .expect("window");
        scene.set_class(window, Some("window".to_owned())).expect("class");
        scene.set_transform(window, placed_at(100.0, 100.0)).expect("placed");
        (scene, window)
    }

    fn placed_at(x: f64, y: f64) -> VisualTransform {
        VisualTransform {
            base: gnoblin_types::Transform::translate(x, y),
            ..VisualTransform::IDENTITY
        }
    }

    /// A child `raw` of `parent` with `bounds`, changed by `change`.
    fn child_of(
        scene: &mut Scene,
        raw: u64,
        parent: NodeId,
        bounds: Rect,
        change: impl FnOnce(&mut NodeSpec),
    ) -> NodeId {
        let node = NodeId::new(raw);
        let mut spec = NodeSpec::new(bounds);
        spec.parent = Some(parent);
        change(&mut spec);
        scene.insert(node, spec).expect("child");
        node
    }

    #[test]
    fn an_unknown_node_has_no_extent_and_a_bare_window_has_its_own_rectangle() {
        let (scene, window) = extent_window();
        assert_eq!(scene.subtree_extent(NodeId::new(99)), None);
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 200, 200)),
            "in the node's own plane, so the placement at (100, 100) is not in it"
        );
    }

    #[test]
    fn the_window_nodes_own_visibility_opacity_and_placement_are_not_applied() {
        let (mut scene, window) = extent_window();
        child_of(&mut scene, 2, window, rect(0, -28, 200, 28), |_| {});
        let shown = scene.subtree_extent(window);
        scene.set_visible(window, false).expect("hidden");
        let mut faded = placed_at(500.0, 400.0);
        faded.opacity = 0.0;
        scene.set_transform(window, faded).expect("faded and moved");
        assert_eq!(shown, Some(rect(0, -28, 200, 228)));
        assert_eq!(
            scene.subtree_extent(window),
            shown,
            "a capture is the window as it is, not as the plugin shows it"
        );
    }

    #[test]
    fn children_outside_the_window_rectangle_grow_the_extent() {
        let (mut scene, window) = extent_window();
        child_of(&mut scene, 2, window, rect(0, -28, 200, 28), |_| {});
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, -28, 200, 228)),
            "a titlebar above"
        );
        child_of(&mut scene, 3, window, rect(-40, -40, 280, 280), |_| {});
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(-40, -40, 280, 280)),
            "a glow all around"
        );
    }

    #[test]
    fn the_client_surface_past_the_window_geometry_is_in_the_extent() {
        let (mut scene, window) = extent_window();
        // A client that draws a 30 pixel shadow margin: its whole buffer is 260 by 260, placed 30 pixels up and left.
        child_of(&mut scene, 2, window, rect(0, 0, 260, 260), |spec| {
            spec.transform = placed_at(-30.0, -30.0);
        });
        assert_eq!(scene.subtree_extent(window), Some(rect(-30, -30, 260, 260)));
        scene
            .set_draw_extent(window, Some(rect(-30, -30, 300, 260)))
            .expect("a draw extent on the window node");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(-30, -30, 300, 260)),
            "the node's own draw extent counts too"
        );
    }

    #[test]
    fn the_window_nodes_effects_pad_the_extent() {
        let (mut scene, window) = extent_window();
        child_of(&mut scene, 2, window, rect(0, -28, 200, 28), |_| {});
        scene.set_effects(window, shadow_of(false)).expect("a content shadow");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(-10, -28, 220, 238)),
            "the bar is not padded by the window's content shadow"
        );
        let (mut scene, window) = extent_window();
        child_of(&mut scene, 2, window, rect(0, -28, 200, 28), |_| {});
        scene.set_effects(window, shadow_of(true)).expect("a frame shadow");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(-10, -38, 220, 248)),
            "a frame shadow reaches 10 pixels above the 28 pixel bar"
        );
    }

    #[test]
    fn a_descendants_effects_pad_its_own_rectangle_only() {
        let (mut scene, window) = extent_window();
        let glow = child_of(&mut scene, 2, window, rect(50, 50, 20, 20), |_| {});
        scene.set_effects(glow, shadow_of(false)).expect("a shadow");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 200, 200)),
            "inside the window already"
        );
        scene
            .set_transform(glow, placed_at(160.0, 0.0))
            .expect("moved to the right edge");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 240, 200)),
            "50 + 160 + 20 + 10 of shadow"
        );
    }

    #[test]
    fn a_hidden_or_transparent_descendant_adds_nothing_and_neither_does_what_is_under_it() {
        let (mut scene, window) = extent_window();
        let hidden = child_of(&mut scene, 2, window, rect(300, 0, 10, 10), |spec| spec.visible = false);
        child_of(&mut scene, 3, hidden, rect(0, 0, 50, 50), |spec| {
            spec.transform = placed_at(0.0, 600.0)
        });
        let mut clear = VisualTransform::IDENTITY;
        clear.opacity = 0.0;
        let transparent = child_of(&mut scene, 4, window, rect(0, 300, 10, 10), |spec| {
            spec.transform = clear
        });
        child_of(&mut scene, 5, transparent, rect(0, 0, 50, 50), |spec| {
            spec.transform = placed_at(0.0, 600.0)
        });
        assert_eq!(scene.subtree_extent(window), Some(rect(0, 0, 200, 200)));
        let mut half = VisualTransform::IDENTITY;
        half.opacity = 0.5;
        scene.set_transform(transparent, half).expect("half transparent");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 200, 650)),
            "a faded node is still drawn, and what is under it; what is under the hidden node still is not"
        );
    }

    #[test]
    fn a_descendants_transform_places_its_area_in_the_window_plane() {
        let (mut scene, window) = extent_window();
        let moved = child_of(&mut scene, 2, window, rect(0, 0, 50, 50), |spec| {
            spec.transform = placed_at(300.0, 10.0);
        });
        assert_eq!(scene.subtree_extent(window), Some(rect(0, 0, 350, 200)));
        // Two levels: the grandchild sits in the child's plane, which is moved.
        child_of(&mut scene, 3, moved, rect(0, 0, 10, 10), |spec| {
            spec.transform = placed_at(0.0, 400.0)
        });
        assert_eq!(scene.subtree_extent(window), Some(rect(0, 0, 350, 420)));
        // A scale about the centre of the child's rectangle, on a window of its own.
        let (mut scene, window) = extent_window();
        let scaled = child_of(&mut scene, 2, window, rect(0, 0, 50, 50), |_| {});
        let mut transform = placed_at(300.0, 10.0);
        transform.base.scale = Vec3::new(2.0, 2.0, 1.0);
        scene.set_transform(scaled, transform).expect("moved and scaled");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, -15, 375, 215)),
            "the 50 pixel child doubled about its centre spans 275 to 375 across and -15 to 85 down"
        );
    }

    #[test]
    fn a_clip_cuts_what_its_children_draw() {
        let (mut scene, window) = extent_window();
        // A clipping node half outside the window, holding a child far bigger than itself.
        let holder = child_of(&mut scene, 2, window, rect(150, 150, 100, 100), |spec| spec.clip = true);
        child_of(&mut scene, 3, holder, rect(-400, -400, 1000, 1000), |_| {});
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 250, 250)),
            "the child adds the part of itself inside the clipping node, and the node adds its own rectangle"
        );
        scene.set_clip(holder, false).expect("clip off");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(-400, -400, 1000, 1000)),
            "without the clip the child is whole"
        );
    }

    #[test]
    fn a_clip_cuts_what_is_wholly_outside_it_and_clips_nest() {
        let (mut scene, window) = extent_window();
        let outer = child_of(&mut scene, 2, window, rect(0, 0, 100, 100), |spec| spec.clip = true);
        let inner = child_of(&mut scene, 3, outer, rect(50, 50, 300, 300), |spec| spec.clip = true);
        child_of(&mut scene, 4, inner, rect(0, 0, 500, 500), |_| {});
        child_of(&mut scene, 5, outer, rect(400, 400, 20, 20), |_| {});
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 200, 200)),
            "everything is cut to the outer rectangle, which is in the window"
        );
    }

    #[test]
    fn the_window_nodes_own_clip_cuts_its_children_and_not_its_own_padding() {
        let (mut scene, window) = extent_window();
        child_of(&mut scene, 2, window, rect(0, -28, 200, 28), |_| {});
        scene.set_clip(window, true).expect("clip");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 200, 200)),
            "a titlebar above a clipping window is cut"
        );
        scene.set_effects(window, shadow_of(false)).expect("a shadow");
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(-10, -10, 220, 220)),
            "the shadow is the window's own and stays"
        );
    }

    #[test]
    fn an_empty_descendant_and_a_fraction_of_a_pixel() {
        let (mut scene, window) = extent_window();
        child_of(&mut scene, 2, window, rect(0, 0, 0, 0), |spec| {
            spec.transform = placed_at(1000.0, 1000.0)
        });
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, 0, 200, 200)),
            "a node with no area draws nothing"
        );
        child_of(&mut scene, 3, window, rect(0, 0, 10, 10), |spec| {
            spec.transform = placed_at(200.4, -0.4)
        });
        assert_eq!(
            scene.subtree_extent(window),
            Some(rect(0, -1, 211, 201)),
            "the extent covers whole pixels: it rounds outward"
        );
    }
}
