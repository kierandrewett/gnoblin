//! The session's scene, and the drawing of one output's frame from it.
//!
//! This is the OutputFrame path between the window
//! manager and a renderer: the window manager decides where a window is, the scene
//! holds what each window looks like and which pixels need redrawing, and
//! [`Composer::compose`] turns that into a [`OutputFrame`] a renderer can draw.
//!
//! It lives in this crate because it is the one place a protocol engine, a backend
//! and the pure scene crate are allowed to meet: `gnoblin-wayland` may not
//! name `gnoblin-render`, so the scene has to sit on the backend side of the
//! contract.
//!
//! # What a composer owns
//!
//! - **One node per drawn window.** A window's node exists exactly while it is
//!   visible and has committed content, because a node is what "these pixels are on
//!   screen" means: a client that attaches no buffer has no node, is never drawn and
//!   damages nothing.
//! - **One node per drawn surface of that window.** A window's subsurfaces and popups are nodes under its node
//!   (class `surface`, `role` `subsurface` or `popup`), each placed by its own offset in its parent's plane, so
//!   they follow the window's transform and opacity and are drawn, damaged, captured and hit-tested through the
//!   scene like the window. The window's own node stays the toplevel surface alone: its size, its effects and
//!   its corner radius never reach a popup. See [`Composer::set_window_surfaces`].
//! - **The stacking order**, bottom first: the scene's sibling order, which is also
//!   what its hit test and the frame use, so they agree about what is on top.
//! - **The windows' visual transforms** (opacity, tint), kept here so a node can be
//!   recreated at a new content size without losing the animation playing on it. The
//!   client's and the rule's opacity factors fold into the opacity, so a frame draws each
//!   window's node alone.
//! - **The scene's damage**, taken once per iteration.
//! - **Its own writes into the plugin's tree.** Every node the composer makes for the tree and every value it reports
//!   there (a window's title and state, a screen's mode, the seat's pointer) goes through `tree_write`: the value is
//!   checked against the tree schema the compositor serves, skipped when the node already holds it, and the change is
//!   recorded from what the scene took. A refused write is logged and publishes nothing. The names it writes are
//!   [`member`]'s, held to the schema catalog by a test.
//!
//! # Coordinates
//!
//! A window's node is placed by the window manager's geometry, which is in global
//! logical coordinates; the scene's output rectangles are in the same space. A
//! frame is output-local, so [`Composer::compose`] subtracts the output's origin.
//! That is why one scene serves every output and why moving an output moves its
//! windows without re-describing them.
//!
//! # Failure modes
//!
//! 1. **A client that attaches no buffer is drawn anyway.** A window with no content
//!    has no node, and a window with no buffer contributes no layer:
//!    `a_window_without_a_buffer_is_never_drawn`.
//! 2. **A closed window keeps its pixels on screen.** Removing a node damages the
//!    rectangle it occupied: `closing_a_window_damages_the_pixels_it_held`.
//! 3. **A move leaves the old pixels behind.** The scene damages a node's projected
//!    bounds before and after a transform change:
//!    `moving_a_window_damages_both_rectangles`.
//! 4. **Damage misses a window whose client drew into the same buffer.** A commit
//!    damages the window's rectangle even though the node did not move:
//!    `a_commit_damages_the_window_it_drew_into`.
//! 5. **A rotated window is drawn as its bounding box.** A window turned about the
//!    depth axis is placed by its matrix, which every renderer draws turned:
//!    `a_rotated_window_is_not_drawn_as_a_bounding_box`.
//! 6. **An output resize keeps the old pixels.** A changed or new output rectangle is
//!    damaged in full, so the first frame on the new buffer repaints everything:
//!    `an_output_resize_damages_the_whole_output`.
//! 7. **A layer is drawn in global coordinates.** A frame is output-local while the
//!    scene is global: `a_second_output_damages_its_own_coordinates`.
//! 8. **A hidden window's move repaints the output.** A window with no node has no
//!    pixels to move: `a_window_that_is_not_visible_damages_nothing_when_it_moves`.
//! 9. **A closed window vanishes at once.** A window the client destroyed fades its last
//!    picture out, copied from its buffer before the client can free it:
//!    `a_closing_window_is_drawn_from_its_picture`.
//! 10. **A popup or a subsurface is not drawn.** The window's surface tree is nodes in the scene, drawn above (or,
//!     for a subsurface placed below its parent, behind) the toplevel surface in the order the client set:
//!     `a_popup_past_the_window_edge_is_drawn_at_its_offset_above_the_window`,
//!     `a_subsurface_below_its_parent_is_drawn_behind_it`.
//!     A window's popups are drawn above every window and the `top` layer, under the `overlay` layer ([`STACKING`]), so a
//!     menu that hangs over a bar or a dock is not drawn under it:
//!     `a_window_popup_is_drawn_above_the_top_layer_and_under_the_overlay_layer`.
//! 11. **A secure window shows through its popups.** The window's mark is on every surface of its tree:
//!     `a_popup_of_a_secure_window_is_secure`.
//! 12. **A secure node is judged by what reads it.** Every path asks the one set `Composer::find_secure` makes for the
//!     frame (a marked window, a node whose `secure` is true, and everything below either), so a View of a node below a
//!     secure one, a View or a window below one, and a window's fade are all secure, and a View's capture never reads
//!     the picture drawn before a mark: `a_source_below_a_secure_ancestor_is_redacted_in_the_views_capture_and_the_view_is_a_secure_layer`
//!     and the cases beside it in `view_secure_tests.rs`.
//! 13. **The plugin's mirror holds a value the scene does not.** A change is only ever recorded from a value the scene
//!     took, and a refused write records nothing: `a_refused_tree_write_changes_nothing_and_publishes_nothing`,
//!     `a_window_state_change_is_in_the_scene_and_in_the_changes`.
//! 14. **A bar or a dock stays over a fullscreen window.** The `top` layer and the plugin's nodes at the `top` band are the
//!     panel level. While the topmost window drawn on an output is fullscreen, a frame leaves that level out of the output
//!     and the pointer does not find it there, whatever drew it (a layer-shell client or a plugin), and it is back once
//!     the window leaves fullscreen or another window of the output has the keyboard. The `overlay` level is never
//!     covered: `a_fullscreen_window_covers_the_panel_level_and_not_the_overlay`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use smithay::backend::allocator::Buffer as _;
use smithay::utils::Transform;

use gnoblin_animation::{Easing, PropertyValue, SampledCurve, VisualProperty, VisualTransform};
use gnoblin_render::scene_ids::NodeIdAllocator;
use gnoblin_render::transaction::{
    Animation, ClassInfo, Motion, PluginTrackEnd, TreeChange, TreeValue, TweenControl, animated_properties,
    land_at_once,
};
use gnoblin_render::{
    Band, Damage, Effects, Mat4, Mesh, NodeKind, NodeSpec, OwnChange, Pass, Projection, Scene, TrackEnd,
    TrackEndReason, TrackSpec, TrackStart, TweenPlayer,
};
use gnoblin_types::{
    Color, Insets, NodeId, Orientation, OutputId, Point, PointF, Rect, RectF, Scale, Size, TrackId, Vec3, WindowId,
};
use gnoblin_wayland_types::decoration::{DecorationWanted, WindowDecoration};

use gnoblin_render_frame::footprint::Footprint;
use gnoblin_render_frame::frame::{
    ContentKey, Layer, Model, OutputFrame, SecureTreatment, Solid, Surface, SurfaceSource,
};
use gnoblin_render_frame::geometry::{buffer_rect_in_surface, quarter_turn};
use gnoblin_render_frame::image::Image;
use gnoblin_render_frame::shm;
use gnoblin_render_frame::view_scene::{ClipPlane, ViewEye, ViewOp, ViewScene, ViewTexture, size_fits};
use gnoblin_render_software::{
    Dressing, Frustum, StereoRig, ViewCamera, ViewLook, ViewProjection, ViewRig, dress, eye_pixel_matrix, eye_sizes,
    pick_view, pixel_size, render_rig_dressed,
};

use crate::log;

pub mod member;
use member::class;

mod tree_write;
use tree_write::TreeSchema;

mod canvases;
use canvases::CanvasPicture;

mod frame_hold;
use frame_hold::FramePart;

mod pins;

mod content;
pub use content::BufferDamage;
use content::ContentTrack;

mod lock_ui;

mod placement;

mod layers;
use gnoblin_wayland_types::layer::{LayerBand, LayerNodeInfo, LayerOverride};
use layers::LayerNode;

mod surface_plugin;
pub use surface_plugin::{PickSurface, SurfacePlugin};

mod window_node;
use window_node::ToplevelNode;
pub use window_node::WindowPicture;

mod seat_input;
pub use seat_input::PluginCursor;

mod screen_frames;
mod screen_switches;
pub use screen_frames::{FrameReport, FrameSummary};

mod linger;
mod present;
pub use linger::MAX_LINGER_MS;

mod held_edges;
pub use screen_switches::ScreenSwitches;

mod bend;
mod frame_values;
mod views;
use bend::LayerSpace;
use frame_values::FrameValues;
pub use frame_values::FrameWriter;
pub use views::Landing;
use views::{VIEW_DEPTH, ViewPicture};

mod shader_watch;

mod motion;
#[cfg(test)]
use motion::MOTION_MS;
use motion::PluginPlay;

/// Reads a client's GPU buffer into a picture, or answers `None` when the backend cannot. A View of a window that
/// shows a GPU buffer draws what this returns: see [`Composer::begin_frame_reading`].
pub type ReadDmabuf<'a> = dyn FnMut(&smithay::backend::allocator::dmabuf::Dmabuf) -> Option<Image> + 'a;

/// The smallest and largest uniform scale the plugin may set on a window, as `set_scale` documents.
const PLUGIN_SCALE_MIN: f32 = 0.01;
const PLUGIN_SCALE_MAX: f32 = 10.0;

/// The largest magnitude, in logical pixels, of each component the plugin may offset a window by.
const PLUGIN_OFFSET_LIMIT: f64 = 100_000.0;

/// Why a blur or shadow on a node placed in 3D is not drawn: the text after the kind in an entry of the node's
/// read-only `skipped` list, and the code the GLES renderer logs when it meets such a layer.
const SKIPPED_ON_3D: &str = "unsupported-effect-on-3d";
/// The reason a node's effect is skipped when the active renderer draws no effect of that kind.
const SKIPPED_BY_RENDERER: &str = "unsupported-by-renderer";
/// Why the blur of a `filter` effect is not drawn by a renderer that draws the filter's grade: the reason on the `filter`
/// entry of the node's `skipped` list.
const SKIPPED_FILTER_BLUR: &str = "unsupported-filter-blur";

/// Why the composer refused a plugin visual value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginVisualError {
    /// The value is not finite or lies outside the range the window methods document.
    OutOfRange,
}

/// How the compositor paces a window's client, as the window node's `frame_policy` and `frame_rate` say.
///
/// The plugin writes both while it holds the tree; with no plugin every window is [`FramePolicy::Auto`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FramePolicy {
    /// The client is answered after every frame that shows its window.
    #[default]
    Auto,
    /// The client is never answered: it draws nothing new until the policy changes.
    Hold,
    /// The client is answered at most once in `interval_ms` milliseconds.
    Throttle {
        /// The shortest time between two answers, in milliseconds. At least 1.
        interval_ms: u32,
    },
}

/// The rate a `throttle` window runs at while the plugin wrote none: the schema's default `frame_rate`.
const DEFAULT_FRAME_RATE: f64 = 30.0;

/// How long the compositor's own window motion takes, in milliseconds. Zero is instant.
///
/// This is the length of the three animations the compositor plays by itself: a window fading in when it maps, fading
/// out when it unmaps or closes, and a placement or other visual change travelling to its target. Whether they play at
/// all is a separate gate: [`Composer::builtin_motion_off`] (the plugin's `builtin_motion` switch) and reduced motion
/// still stop every one of them, whatever the lengths are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionPolicy {
    /// How long a mapping window takes to fade in.
    pub map_fade_ms: u32,
    /// How long an unmapping or closing window takes to fade out.
    pub unmap_fade_ms: u32,
    /// How long a placement, move or other visual change takes to reach its target.
    pub retarget_ms: u32,
}

impl MotionPolicy {
    /// Every window change lands at once.
    pub const INSTANT: Self = Self {
        map_fade_ms: 0,
        unmap_fade_ms: 0,
        retarget_ms: 0,
    };
}

impl Default for MotionPolicy {
    /// Instant: a session with no plugin to say how windows should move has windows that land at once. The desktop's 200 ms
    /// look is the bundled `window-fades` plugin's to set, through [`Setting::Motion`] (`motion.*`); with it off, windows land
    /// at once.
    fn default() -> Self {
        Self::INSTANT
    }
}

/// A compositor policy knob that is not a tree member, set through [`Composer::setting_set`].
///
/// The one entry point the compositor's own configuration and, later, a provider registered through the C ABI write
/// through, so a setting has a single owner. Each variant names its key: the mechanism is in core and the policy that
/// turns a configuration document into a value is a provider's (std's configuration observer).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Setting {
    /// How long the compositor's own window motion takes (`window.motion`).
    Motion(MotionPolicy),
    /// The magnifier's factor, between the frame's `MIN_ZOOM` and `MAX_ZOOM`, or `None` for no magnifier
    /// (`a11y.zoom`). A factor of 1 is the identity and draws as no magnifier.
    Zoom(Option<f32>),
    /// The colour transform rows every output is drawn through, or `None` for colours left unchanged
    /// (`a11y.filter`).
    ColourFilter(Option<[[f32; 5]; 4]>),
}

/// A window's committed content: the crop to draw and its logical size.
///
/// It is the part of a commit the scene needs, and it deliberately excludes the
/// buffer: node placement, damage and hit testing are the same whether the pixels
/// come from shared memory or a DMA buffer, and a test can describe content without
/// a Wayland client.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Content {
    /// The crop to draw, in the buffer's own pixels.
    pub src: RectF,
    /// The crop's logical size on the output: a viewport can scale it.
    pub size: Size,
    /// The buffer's `wl_surface.set_buffer_transform` orientation.
    pub transform: Transform,
}

/// Where rectangles of a buffer (`rects`, in the buffer's own pixels) are shown in the plane of the node that draws
/// `content` of that buffer with its top-left corner at `at`: each grown by one buffer pixel on every side (a buffer drawn
/// scaled is filtered, so a pixel is seen in its neighbours), cut to the crop, turned by the buffer transform and scaled
/// to the content's size. `None` for an empty crop, which shows nothing a rectangle can be placed in.
fn buffer_parts(content: &Content, rects: &[Rect], at: (i32, i32)) -> Option<Vec<RectF>> {
    let src = content.src;
    let crop = if quarter_turn(content.transform) {
        [src.height, src.width]
    } else {
        [src.width, src.height]
    };
    if !(crop[0] > 0.0 && crop[1] > 0.0) {
        return None;
    }
    let scale = [
        f64::from(content.size.width) / crop[0],
        f64::from(content.size.height) / crop[1],
    ];
    let parts = rects.iter().filter_map(|rect| {
        let left = (f64::from(rect.x) - 1.0).max(src.x);
        let top = (f64::from(rect.y) - 1.0).max(src.y);
        let right = (f64::from(rect.x) + f64::from(rect.width) + 1.0).min(src.right());
        let bottom = (f64::from(rect.y) + f64::from(rect.height) + 1.0).min(src.bottom());
        (right > left && bottom > top).then(|| {
            let [x, y, width, height] = buffer_rect_in_surface(
                content.transform,
                [left - src.x, top - src.y, right - left, bottom - top],
                crop,
            );
            RectF::new(
                f64::from(at.0) + x * scale[0],
                f64::from(at.1) + y * scale[1],
                width * scale[0],
                height * scale[1],
            )
        })
    });
    Some(parts.collect())
}

/// What a surface of a window's tree is, besides the window's own toplevel surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeSurfaceRole {
    /// A `wl_subsurface` of the toplevel surface, of a popup or of another subsurface.
    Subsurface,
    /// An `xdg_popup`.
    Popup,
}

impl TreeSurfaceRole {
    /// The `role` the surface's node publishes to the tree.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Subsurface => "subsurface",
            Self::Popup => "popup",
        }
    }
}

/// One surface of a window's tree below its toplevel surface: what it is, where it sits and what it shows.
///
/// The list a window is given ([`Composer::set_window_surfaces`]) is in tree order: a surface comes after its
/// parent, and the surfaces that share a parent are in the order they paint, bottom first.
#[derive(Clone, Debug)]
pub struct TreeSurface {
    /// Names the surface among the others of the window. It is stable for the surface's life, so the surface keeps
    /// its node across lists.
    pub key: u64,
    /// The `key` of the surface this one is placed against, or `None` for the window's toplevel surface.
    pub parent: Option<u64>,
    /// What the surface is.
    pub role: TreeSurfaceRole,
    /// Whether the surface paints before its parent's own pixels, which is a subsurface placed below its parent.
    pub behind: bool,
    /// The surface's top left corner in its parent's plane, in logical pixels.
    pub offset: Point,
    /// The `wp_alpha_modifier_v1` factor the surface committed, one when it set none. It multiplies the opacity
    /// of everything under the surface too.
    pub alpha: f32,
    /// What the surface committed.
    pub content: Content,
    /// Where its pixels come from.
    pub source: SurfaceSource,
    /// Whether the surface committed since the last list, so its pixels may have changed under the same buffer.
    pub damaged: bool,
    /// What Smithay recorded of the surface's commits, so the composer can tell a renderer which rectangles of its
    /// pixels changed. `None` when the caller has none: the change is then unknown, and drawn whole.
    pub buffer_damage: Option<BufferDamage>,
}

/// A surface of a window's tree that has a scene node.
#[derive(Clone, Debug)]
struct TreeNode {
    node: NodeId,
    /// The parent surface the node was made under, so a surface that moves to another parent is made again.
    parent: Option<u64>,
    role: TreeSurfaceRole,
    /// The position and size last published to the tree, as `[x, y, width, height]`; NaN before the first.
    published: [f64; 4],
    /// What the plugin last asked of the node (`placement_override`, `stack`, `visible`).
    seen: surface_plugin::PluginSeen,
    /// What the surface's pixels are, and what the last commit changed in them.
    track: ContentTrack,
}

/// What owns a surface tree: a window, whose toplevel surface is its root, or a layer-shell surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TreeOwner {
    /// A window.
    Window(WindowId),
    /// A layer surface, by the node the composer made for it ([`Composer::add_layer_node`]).
    Layer(NodeId),
}

/// One part of a frame's stacking: a frame draws the parts in [`STACKING`]'s order, bottom first, and the pointer finds what
/// is drawn in the same order from the top, so what is drawn on top under the pointer is what takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stratum {
    /// The surfaces of one layer of the layer-shell protocol, each with its subsurfaces and without its popups.
    Layer(LayerBand),
    /// The plugin's nodes in one band other than `normal`.
    Band(Band),
    /// The windows, with the plugin's nodes and Views of the `normal` band among and above them.
    Windows,
    /// The popups of every window, in the windows' order, except one the plugin put behind its window.
    WindowPopups,
    /// The popups of every layer surface.
    LayerPopups,
}

impl Stratum {
    /// Whether a fullscreen window covers this part of the stacking on its output: the panel level above the windows, which
    /// is what a bar or a dock sits at, the surfaces of the `top` layer and the plugin's nodes at the `top` band. The
    /// `overlay` layer and band stay over it, so a volume display, a notification or a lock screen is still seen, and a
    /// popup of a window stays over the window ([`Composer::panels_covered`]).
    #[must_use]
    pub const fn is_covered_by_fullscreen(self) -> bool {
        matches!(self, Self::Layer(LayerBand::Top) | Self::Band(Band::Top))
    }
}

/// The frame's stacking, bottom first. A window's popups are above every window and the `top` layer, so a menu that hangs
/// past its window over a bar or a dock is drawn over it and takes the pointer there; the `overlay` layer stays above them.
/// A layer surface's popups are above everything, so a bar's menu is not hidden by what it opens over.
/// On an output where a fullscreen window covers the panel level ([`Composer::panels_covered`]), the strata that
/// [`Stratum::is_covered_by_fullscreen`] names are left out of the frame and are not found by the pointer.
pub const STACKING: [Stratum; 11] = [
    Stratum::Layer(LayerBand::Background),
    Stratum::Band(Band::Background),
    Stratum::Layer(LayerBand::Bottom),
    Stratum::Band(Band::Bottom),
    Stratum::Windows,
    Stratum::Layer(LayerBand::Top),
    Stratum::Band(Band::Top),
    Stratum::WindowPopups,
    Stratum::Layer(LayerBand::Overlay),
    Stratum::Band(Band::Overlay),
    Stratum::LayerPopups,
];

/// The surfaces below an owner's root surface and the scene nodes made for the ones that are drawn.
#[derive(Clone, Debug, Default)]
struct SurfaceTree {
    /// The surfaces, in tree order. See [`TreeSurface`].
    list: Vec<TreeSurface>,
    /// The scene node of each surface in `list` that is drawn, by the surface's key.
    nodes: BTreeMap<u64, TreeNode>,
    /// The key of each node in `nodes`.
    keys: BTreeMap<NodeId, u64>,
}

/// What a closing window becomes once its fade ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseEnd {
    /// The window was destroyed: it is forgotten, and leaves the stacking order.
    Remove,
    /// The client unmapped it: its node goes but the window stays known, so a later
    /// re-map can draw it again.
    Hide,
}

/// A window that is closing: the picture it kept and the crop it was drawn with.
#[derive(Clone, Debug)]
struct Closing {
    /// The pixels the window keeps: a copy of its buffer, read back when the window was closed, or a client's GPU
    /// buffer, which the handle keeps alive with its own plane descriptors and a GPU renderer draws as it drew the
    /// window.
    source: SurfaceSource,
    /// The crop and transform the window was drawn with, so the picture matches it.
    content: Content,
    /// What the window becomes when the fade ends.
    on_end: CloseEnd,
}

/// One managed window's rendering state.
#[derive(Clone, Debug)]
struct WindowNode {
    /// The scene node, while the window is drawn.
    node: Option<NodeId>,
    /// The window's frame rectangle in global logical coordinates: where the window geometry the client set
    /// (`xdg_surface.set_window_geometry`), or the whole surface when it set none, sits. The window's node is this
    /// rectangle: its position is the geometry's origin and its size the geometry's size.
    geometry: Rect,
    /// Where the window geometry starts inside the client's surface, in surface-local pixels; zero when it set none.
    /// The surface is drawn at the node's origin less this offset, so a shadow or a bar the client draws outside its
    /// window geometry is drawn and is not the window.
    surface_offset: (i32, i32),
    /// The size of the window geometry the client set, `None` while it set none and the whole surface is the window.
    geometry_size: Option<Size>,
    /// Its visual transform, kept across node recreation.
    transform: VisualTransform,
    /// The client's `wp_alpha_modifier_v1` factor for its surface, one when it set none.
    /// `target` folds it into the node's opacity.
    surface_alpha: f32,
    /// The opacity a matched window rule sets, one when none does. `target` folds it into the
    /// node's opacity beside the placement's, which the layout rewrites on every placement.
    rule_opacity: f32,
    /// The plugin's opacity for the window, one when it set none. It multiplies the group
    /// opacity in the target, beside the placement's, so a placement write never clobbers it.
    plugin_opacity: f32,
    /// The plugin's uniform scale about the window's centre, one when it set none.
    plugin_scale: f32,
    /// The plugin's offset in logical pixels, zero when it set none. It rides on the placement.
    plugin_offset: (f64, f64),
    /// The depth, rotation and scale of the window's own target ([`Composer::target`]) the last retarget took. While the
    /// plugin holds the tree, a retarget whose target still has these keeps the node's own values, which are the
    /// plugin's; only a new placement of the compositor's moves them.
    applied_base: Option<gnoblin_types::Transform>,
    /// Whether the window is on screen at all (mapped, on the active workspace).
    visible: bool,
    /// Whether the window's surface is secure, so a capture masks it. The plugin sets it by writing `secure` on the
    /// window's node.
    secure: bool,
    /// The client's content, when it has committed one.
    content: Option<Content>,
    /// The pixels the content is read from, when the client has attached a buffer.
    buffer: Option<SurfaceSource>,
    /// The window's last picture, once it is closing: drawn in place of its buffer until its
    /// fade ends, when the window is removed.
    closing: Option<Closing>,
    /// The client's title and app id, stored on the window's node for the tree to read.
    title: String,
    app_id: String,
    /// The content size the node's bounds were last set from. The bounds follow the content only
    /// when it changes, so a width the plugin wrote survives the client's commits.
    applied_size: Option<Size>,
    /// The size the client was last asked to draw ([`Composer::window_asked_size`]).
    asked_size: Option<(u32, u32)>,
    /// The position and size last published to the node, as `[x, y, width, height]`.
    published_geometry: Option<[f64; 4]>,
    /// The window state last published to the node: focused, fullscreen, maximised, minimised.
    published_state: Option<[bool; 4]>,
    /// Whether `unresponsive` was last published to the node as true. A node starts false.
    published_unresponsive: bool,
    /// The window this one is a dialog of (`xdg_toplevel.set_parent`, xdg-foreign), by identity: the parent may map
    /// after the dialog, so the node it names is looked up when the relation is published.
    parent: Option<WindowId>,
    /// The parent's node last published to this node's `parent_window`. `None` is a window with no parent.
    published_parent: Option<NodeId>,
    /// Whether the window opened on a token a launcher minted, as the plugin reads it in `from_launcher`.
    from_launcher: bool,
    /// Whether `from_launcher` was last published to the node as true. A node starts false.
    published_from_launcher: bool,
    /// What kind of toplevel the window is (`normal`, `dialog`, `modal`), as the plugin reads it in `kind`.
    kind: &'static str,
    /// The `kind` last published to the node. A node starts `normal`.
    published_kind: &'static str,
    /// The `WM_CLASS` class and instance of an X11 window, `None` for a Wayland window: the plugin reads them in `xwayland`,
    /// `x11_class` and `x11_instance`.
    x11: Option<(String, String)>,
    /// Whether `x11` was published to the node. A node starts as a Wayland window.
    published_x11: bool,
    /// What the client asked of `xdg-decoration` and what the compositor answered. A node starts at the schema's
    /// defaults (`unset`, `client`).
    decoration: (DecorationWanted, WindowDecoration),
    /// The pair last published to the node.
    published_decoration: (DecorationWanted, WindowDecoration),
    /// The DBus service and object path of the window's application menu (`org_kde_kwin_appmenu`). Both are empty
    /// while the client set none, which is the schema's default.
    appmenu: (String, String),
    /// The pair last published to the node.
    published_appmenu: (String, String),
    /// The region the client asked to have blurred behind the window (`ext-background-effect-v1`), four numbers per
    /// rectangle from the window geometry's top-left; empty for none, which is the schema's default.
    blur_region: Vec<f64>,
    /// The region last published to the node.
    published_blur_region: Vec<f64>,
    /// The sizes the client says it can be drawn at, as the node's `size_hints` holds them; empty until it states any, which is
    /// the schema's default.
    size_hints: Vec<f64>,
    /// The hints last published to the node.
    published_size_hints: Vec<f64>,
    /// What was last published to the node's `committed_size`: the size the client drew, or empty.
    published_committed: Vec<f64>,
    /// The rectangle the window's node takes hits over beyond its own bounds, in surface-local pixels: the surface
    /// tree's, when a subsurface reaches past the root surface.
    hit_extent: Option<Rect>,
    /// The draw and hit extents last set on the node, in the node's local plane, so a sync that changes neither
    /// damages nothing.
    applied_extents: (Option<Rect>, Option<Rect>),
    /// The scene node of the window's toplevel surface, the child of the window's node that stands for the client's
    /// whole buffer. It lives and dies with the window's node.
    toplevel: Option<ToplevelNode>,
    /// The surfaces below the window's toplevel surface, and the nodes made for them.
    tree: SurfaceTree,
    /// What the window's own surface's pixels are, and what the last commit changed in them.
    track: ContentTrack,
    /// The key of the picture the window keeps while it closes, which is one commit of a surface of its own.
    snapshot_key: Option<Arc<ContentKey>>,
    /// Set while the compositor holds the window's node out of the picture until the plugin has placed it (`placement.rs`).
    placing: Option<placement::Placing>,
    /// The far edges a resize from the near side holds while the plugin names it in `resize_edges` ([`held_edges`]).
    held: held_edges::HeldEdges,
    /// Whether the window is presented: a timed write of the plugin moves its size, so its node's rectangle is the one it
    /// shows and the client's picture is drawn stretched to it, until the client has drawn the size ([`present`]).
    presenting: bool,
    /// The picture the window showed before a client committed a new size while it was presented, fading out over the new one.
    dissolve: Option<present::Dissolve>,
}

impl WindowNode {
    /// Forgets the window's node, which has gone (the client unmapped the window, or it was hidden): what was made under it and
    /// what was published to it. A node made for the window later starts at the schema's defaults, so everything the window
    /// holds (its size above all, which a plugin sizes a new window from) is published to that node again.
    fn forget_node(&mut self) {
        self.node = None;
        self.applied_extents = (None, None);
        self.toplevel = None;
        self.placing = None;
        // The nodes under the window's node went with it; the tree is kept to be made again.
        self.tree.nodes.clear();
        self.tree.keys.clear();
        self.published_geometry = None;
        self.published_state = None;
        self.published_unresponsive = false;
        self.published_parent = None;
        self.published_from_launcher = false;
        self.published_kind = "normal";
        self.published_x11 = false;
        self.published_decoration = (DecorationWanted::Unset, WindowDecoration::Client);
        self.published_appmenu = (String::new(), String::new());
        self.published_blur_region = Vec::new();
        self.published_size_hints = Vec::new();
        self.published_committed = Vec::new();
        self.presenting = false;
        self.dissolve = None;
    }
}

/// What an output is, beyond its rectangle: the values the compositor publishes on the output's screen node.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenInfo {
    pub make: String,
    pub model: String,
    /// The mode being driven, as `WxH@Hz`.
    pub mode: String,
    /// The scale the user set for the output.
    pub scale: f64,
    /// The supersample factor: the output is composed at this multiple of its mode.
    pub supersample: f64,
    /// The scale the output is composed at and every client is told: `scale` times `supersample`, taken from the
    /// exact ratio the backend composes at so it equals the `buffer_scale` of a picture on the output to the last bit.
    pub effective_scale: f64,
    /// How the output is turned: published as the screen node's `transform`.
    pub transform: Orientation,
    /// Whether the layout's primary logical monitor is on this output.
    pub primary: bool,
    /// The connector the backend knows the output by.
    pub connector: String,
    /// The monitor's EDID identity, empty when it reports none.
    pub identity: String,
    /// The connector this output shows a copy of, empty when it shows its own picture.
    pub mirror_of: String,
    /// Whether the output is on.
    pub enabled: bool,
}

/// What the memory budget says about the whole session: the bytes of every client's live buffers, the budget, the
/// requests refused since the session began and the bytes evicted from caches since then. They are published on every
/// output's screen node (`gpu_memory_*`), the same value on each, because the tree has no node for the session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionMemory {
    /// The bytes of every client's live buffers.
    pub clients: u64,
    /// The budget, or zero when it is off.
    pub budget: u64,
    /// The requests refused since the session began.
    pub refused: u64,
    /// The bytes evicted from caches since the session began.
    pub evicted: u64,
}

/// What one output's screen node says about GPU memory: the bytes its renderer holds by kind, the bytes capture keeps, and
/// the session-wide figures that every output's node carries alike. All are 0 before the figures are first published.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputMemory {
    /// The render target's bytes.
    pub target: u64,
    /// The scratch pictures' bytes.
    pub scratch: u64,
    /// The staging buffers' bytes.
    pub staging: u64,
    /// The View pictures' bytes.
    pub views: u64,
    /// The bytes capture keeps of the output's last frame.
    pub capture: u64,
    /// Everything the output holds.
    pub total: u64,
    /// The bytes of every client's live buffers.
    pub clients: u64,
    /// The session's memory budget, 0 when it is off.
    pub budget: u64,
    /// The requests refused since the session began.
    pub refused: u64,
    /// The bytes evicted from caches since the session began.
    pub evicted: u64,
}

/// The session's scene and the windows it draws.
#[derive(Debug)]
pub struct Composer {
    scene: Scene,
    windows: BTreeMap<WindowId, WindowNode>,
    /// Paint order, bottom first. It holds every window the composer knows, so a
    /// window that is not drawn yet still has a place for when it is.
    order: Vec<WindowId>,
    background: Color,
    /// The ids of the nodes this composer creates, all in the compositor's range.
    node_ids: NodeIdAllocator,
    /// The damage of the iteration being drawn, taken once by
    /// [`Composer::begin_frame`] and consumed output by output.
    damage: Option<Damage>,
    /// The damage of earlier iterations on the outputs nobody asked a frame of, which joins the damage of the iteration
    /// after it. A frame is drawn from the damage, so a change an output was never asked about must wait for it.
    carried: Damage,
    /// The outputs a frame was asked of in this iteration: [`Composer::compose`] and every other way an output is
    /// described note it, and [`Composer::end_frame`] keeps the damage of the rest. Behind a cell because describing an
    /// output reads the composer and changes nothing a caller sees.
    asked: RefCell<BTreeSet<OutputId>>,
    /// Animations of window properties, driven by [`Composer::advance_motion`].
    motion: TweenPlayer,
    /// The live track for each window property, so a retarget can supersede it.
    tracks: BTreeMap<(WindowId, VisualProperty), TrackId>,
    /// The live track of each property the plugin animated with a timed `set`, so a later write to
    /// the same property ends or supersedes it.
    plugin_tracks: BTreeMap<(NodeId, VisualProperty), TrackId>,
    /// The timed `set`s of the plugin whose tracks are still running, by an id of their own.
    plugin_plays: BTreeMap<u64, PluginPlay>,
    /// The id the next play takes.
    next_play: u64,
    /// The play each running plugin track belongs to.
    track_plays: BTreeMap<TrackId, u64>,
    /// The running tracks of each `tween` node's group, which its `progress`, `paused` and `reverse` drive.
    groups: BTreeMap<NodeId, BTreeSet<TrackId>>,
    /// The timed `set`s that have ended since the tree last took them, for the `track_ended` signal.
    plugin_ends: Vec<PluginTrackEnd>,
    /// When set, a change lands at once instead of being animated.
    reduced_motion: bool,
    /// How long the compositor's own window motion takes, as the last [`Setting::Motion`] set it; instant until one does.
    motion_policy: MotionPolicy,
    /// The magnifier's factor, as the last [`Setting::Zoom`] set it.
    zoom: Option<f32>,
    /// The colour transform rows, as the last [`Setting::ColourFilter`] set them.
    colour_filter: Option<[[f32; 5]; 4]>,
    /// Where the cursor was last drawn, in global layout coordinates, or `None` when hidden.
    cursor: Option<Rect>,
    /// Where a client's drag icon was last drawn, in global layout coordinates, or `None` when none is up.
    drag_icon: Option<Rect>,
    /// The tree changes made since the frame last took them, in the order the scene took them: see [`tree_write`].
    tree_changes: Vec<TreeChange>,
    /// The schema the composer's own tree writes are checked against.
    schema: TreeSchema,
    /// The `skipped` list last published for each node that had one, so only a change is sent.
    skipped_published: BTreeMap<NodeId, Vec<String>>,
    /// Window nodes created since the last take, announced to the plugin as ready.
    tree_ready: Vec<NodeId>,
    /// Lock nodes whose session lock went `pending` since the last take, announced to the plugin
    /// as `requested`.
    lock_requested: Vec<NodeId>,
    /// The compositor's seat node for the main wl_seat, once added. It holds the pointer and focus.
    main_seat: Option<NodeId>,
    /// The compositor's lock node, once added. Its `state` is the session lock's state, so a
    /// plugin that attaches while the session is locked reads it in the snapshot.
    lock_node: Option<NodeId>,
    /// The node of each layer-shell surface the protocol engine made one for. See [`Composer::add_layer_node`].
    layer_nodes: BTreeMap<NodeId, LayerNode>,
    /// Whether the canvases under the lock node changed since [`Composer::take_lock_ui_changed`].
    lock_ui_changed: bool,
    /// The focus node the compositor last wrote to the main seat. A `focus` the scene holds
    /// that differs from this was written by the plugin.
    published_focus: Option<NodeId>,
    /// The node the plugin holds the main seat's focus on, when that node is not a window. The
    /// compositor's "no window has focus" does not take it back, so the plugin's keys still reach it.
    plugin_focus: Option<NodeId>,
    /// The screen node of each output, created with the output and removed with it.
    screens: BTreeMap<OutputId, NodeId>,
    /// Whether the plugin host held the tree at the last placement check. While it does, the composer
    /// leaves the node's x and y to the plugin.
    placing: bool,
    /// The pictures of the View nodes, each rendered from its source subtree and kept until
    /// that subtree, its camera or the view itself changes.
    views: BTreeMap<NodeId, ViewPicture>,
    /// Whether the active renderer draws a View's subtree into a texture on the GPU. When it does, a View is drawn
    /// as a [`ViewScene`] the renderer draws; when it does not, the composer draws the picture on the CPU. The
    /// compositor sets it once from the backend before any frame.
    gpu_views: bool,
    /// The Views a consumer reads now (a capture session, a frame or a still waiting): on the CPU path a View drawn at a
    /// scale other than 1 draws the capture's picture, the View at its own size, only for these.
    captured_views: BTreeSet<NodeId>,
    /// The nodes of the windows a consumer reads now: only these have a picture ([`Composer::set_captured_windows`]).
    captured_windows: BTreeSet<NodeId>,
    /// The count of View draws, which numbers each [`ViewScene`] so a renderer that holds the texture of a revision
    /// draws nothing for it.
    view_revision: u64,
    /// The milliseconds the loop has advanced the composer by ([`Composer::advance_motion`]), which is the clock a
    /// View's `fps` is paced on. A test moves it the way the loop does.
    view_clock_ms: u64,
    /// The closed windows the plugin keeps, each with the `view_clock_ms` its time runs out at (`linger.rs`).
    lingering: BTreeMap<WindowId, u64>,
    /// The windows whose first frames are logged, with how many frames drew each so far (`placement.rs`).
    first_frames: BTreeMap<WindowId, u32>,
    /// The Views whose source changed inside their `fps` slot: each is drawn at the slot's end, from the state it is
    /// in then, so any number of changes in a slot cost one draw.
    paced_views: BTreeSet<NodeId>,
    /// What a View's capture picture draws in place of a secure node, the same choice an output capture makes for a
    /// secure layer. It is fixed for the session by the `capture.secure-treatment` setting.
    secure_treatment: SecureTreatment,
    /// The nodes that are secure in the frame being drawn: see [`Composer::find_secure`]. Taken once per frame by
    /// [`Composer::begin_frame_reading`], which damages the nodes whose answer changed, and read by every path that
    /// shows or captures a node: the layers a frame marks secure and the redaction of each View's capture.
    secure_scope: BTreeSet<NodeId>,
    /// The outputs whose panel level a fullscreen window covers ([`Composer::find_panel_cover`]), as the last frame left
    /// them. [`Composer::begin_frame_reading`] takes it once per frame and damages an output whose answer changed, and the
    /// frame ([`Composer::compose`]) and the pointer's lookup both read it, so what is drawn is what takes input.
    panel_cover: BTreeSet<OutputId>,
    /// The effect kinds ([`Pass::name`]) the active renderer draws. A node's effect of any other kind is named in its
    /// `skipped` list. The compositor sets it once from the backend before any frame; until then every kind is
    /// taken as drawn.
    effect_kinds: &'static [&'static str],
    /// Whether the active renderer blurs what a `filter` effect paints. Until the compositor says otherwise it is taken as
    /// drawn, like the kinds.
    filter_blur: bool,
    /// Whether the active renderer draws a layer through a mesh ([`Mesh`]). Until the compositor says otherwise it is
    /// taken as drawn, like the kinds.
    meshes: bool,
    /// The effect kinds the active renderer draws on a layer a matrix places (in 3D or turned). A node so placed that has
    /// an effect of any other kind is drawn without it and names it `unsupported-effect-on-3d`. Until the compositor
    /// says otherwise it is what the GPU renderers draw there.
    spatial_effects: &'static [&'static str],
    /// Whether the tree accepts a `shader` effect (`compositor.user-shaders`), published on the main seat as
    /// `user_shaders`. The compositor sets it once before any frame.
    user_shaders: bool,
    /// The frame-cost watchdog of the shader pass and the sources a renderer could not build: see [`shader_watch`].
    shaders: shader_watch::ShaderWatch,
    /// The pictures of the `buffer` nodes, each kept until its `pixels` is written again.
    canvases: BTreeMap<NodeId, CanvasPicture>,
    /// What each `buffer` node that hangs from a window's node keeps of its pictures, so it is drawn at the size the
    /// window's content has while the client lags a resize: see [`frame_hold`].
    frame_parts: BTreeMap<NodeId, FramePart>,
    /// The scale each output composes at, which a buffer on it is asked to render at so its text and strokes are sharp.
    output_scales: BTreeMap<OutputId, Scale>,
    /// What the frame hooks write for the frame about to be composed: see [`frame_values`].
    frame_values: FrameValues,
    /// The nodes with a `pin`, which each frame works out from their parent's size: see [`pins`].
    pinned: BTreeSet<NodeId>,
}

impl Default for Composer {
    fn default() -> Self {
        Self::new()
    }
}

impl Composer {
    /// An empty scene with an opaque black background. It has no tree schema, so its writes are held to the scene alone.
    #[must_use]
    pub fn new() -> Self {
        Self::build(TreeSchema::none())
    }

    /// An empty scene that checks its own tree writes against `classes`, the schema the plugin's transactions are
    /// checked against.
    #[must_use]
    pub fn with_tree(classes: Arc<dyn ClassInfo + Send + Sync>) -> Self {
        Self::build(TreeSchema::new(classes))
    }

    fn build(schema: TreeSchema) -> Self {
        let mut node_ids = NodeIdAllocator::new();
        let mut scene = Scene::new();
        // The plugin's root takes the allocator's first id, so it is the same for the session. It has no size until the
        // plugin writes one, as its tree values say (the schema's 0 by 0): a node takes input over its rectangle, so a
        // placeholder size would take the pointer over a corner of the output where nothing is drawn.
        let root = node_ids.allocate().expect("a fresh allocator has an id for the root");
        scene
            .insert(root, NodeSpec::new(Rect::new(0, 0, 0, 0)))
            .expect("the root is a fresh node");
        scene.set_root(Some(root)).expect("the root was just inserted");
        // The root is the generic `node` of the tree schema: the plugin's stock classes resolve it by name.
        scene
            .set_class(root, Some(class::NODE.to_owned()))
            .expect("the root was just inserted");
        Self {
            scene,
            windows: BTreeMap::new(),
            order: Vec::new(),
            background: Color::BLACK,
            node_ids,
            damage: None,
            carried: Damage::default(),
            asked: RefCell::new(BTreeSet::new()),
            motion: TweenPlayer::new(),
            tracks: BTreeMap::new(),
            plugin_tracks: BTreeMap::new(),
            plugin_plays: BTreeMap::new(),
            next_play: 0,
            track_plays: BTreeMap::new(),
            groups: BTreeMap::new(),
            plugin_ends: Vec::new(),
            reduced_motion: false,
            motion_policy: MotionPolicy::default(),
            zoom: None,
            colour_filter: None,
            cursor: None,
            drag_icon: None,
            tree_changes: Vec::new(),
            schema,
            skipped_published: BTreeMap::new(),
            tree_ready: Vec::new(),
            lock_requested: Vec::new(),
            main_seat: None,
            lock_node: None,
            layer_nodes: BTreeMap::new(),
            lock_ui_changed: false,
            published_focus: None,
            plugin_focus: None,
            screens: BTreeMap::new(),
            placing: false,
            views: BTreeMap::new(),
            gpu_views: false,
            captured_views: BTreeSet::new(),
            captured_windows: BTreeSet::new(),
            view_revision: 0,
            view_clock_ms: 0,
            lingering: BTreeMap::new(),
            first_frames: BTreeMap::new(),
            paced_views: BTreeSet::new(),
            secure_treatment: SecureTreatment::default(),
            secure_scope: BTreeSet::new(),
            panel_cover: BTreeSet::new(),
            effect_kinds: Pass::NAMES,
            filter_blur: true,
            meshes: true,
            spatial_effects: gnoblin_render_frame::capabilities::SPATIAL_EFFECTS,
            user_shaders: true,
            shaders: shader_watch::ShaderWatch::default(),
            canvases: BTreeMap::new(),
            frame_parts: BTreeMap::new(),
            output_scales: BTreeMap::new(),
            frame_values: FrameValues::default(),
            pinned: BTreeSet::new(),
        }
    }

    /// The colour behind every window.
    #[must_use]
    pub fn background(&self) -> Color {
        self.background
    }

    /// Sets the colour behind every window and damages every output.
    pub fn set_background(&mut self, colour: Color) {
        if !colour.is_finite() || colour == self.background {
            return;
        }
        self.background = colour;
        let outputs: Vec<OutputId> = self.scene.outputs().keys().copied().collect();
        for output in outputs {
            self.scene.damage_output(output);
        }
    }

    /// Declares or replaces an output's rectangle.
    ///
    /// A new output has never been drawn and a moved or resized one has no valid
    /// pixels yet, so both are damaged in full: the renderer's buffer for it is
    /// either new or stale.
    pub fn set_output(&mut self, output: OutputId, rect: Rect) {
        let previous = self.scene.outputs().get(&output).copied();
        self.scene.set_output(output, rect);
        if previous != Some(rect) {
            self.scene.damage_output(output);
        }
        self.sync_screen(output, rect);
    }

    /// Declares the screen node of an output the desktop gives no place of its own (a mirror, or one that is off):
    /// the node exists and carries `rect`, but the scene draws and damages nothing for it, so no window, pointer or
    /// damage computation sees a second monitor. A previous real declaration of the output is withdrawn.
    pub fn set_shadow_output(&mut self, output: OutputId, rect: Rect) {
        self.scene.remove_output(output);
        self.sync_screen(output, rect);
    }

    /// Declares the scale an output composes at. A canvas on it is painted at this scale on the next frame.
    pub fn set_output_scale(&mut self, output: OutputId, scale: Scale) {
        if self.output_scales.insert(output, scale) != Some(scale) {
            self.scene.damage_output(output);
        }
    }

    /// Removes an output, its damage and its screen node.
    pub fn remove_output(&mut self, output: OutputId) {
        self.end_frame_values(output);
        self.scene.remove_output(output);
        self.output_scales.remove(&output);
        if let Some(node) = self.screens.remove(&output) {
            self.drop_node(node);
        }
        self.publish_seat_screen();
    }

    /// The screen node of an output, once the composer has declared it.
    #[must_use]
    pub fn screen_node(&self, output: OutputId) -> Option<NodeId> {
        self.screens.get(&output).copied()
    }

    /// Creates the output's screen node under the root on first sight, and publishes its
    /// geometry on every change. The name is the output's id, `output-N`.
    fn sync_screen(&mut self, output: OutputId, rect: Rect) {
        let node = match self.screens.get(&output).copied() {
            Some(node) => node,
            None => {
                let Some(id) = self.node_ids.allocate() else {
                    return;
                };
                let Some(root) = self.scene.root_ids().first().copied() else {
                    return;
                };
                let mut spec = NodeSpec::new(rect);
                spec.parent = Some(root);
                spec.input = false;
                if self.create(id, spec, class::SCREEN).is_err() {
                    return;
                }
                self.write(
                    id,
                    member::node::NAME,
                    TreeValue::Text(format!("output-{}", output.get())),
                );
                self.screens.insert(output, id);
                id
            }
        };
        for (key, value) in [
            (member::node::X, f64::from(rect.x)),
            (member::node::Y, f64::from(rect.y)),
            (member::node::WIDTH, f64::from(rect.width)),
            (member::node::HEIGHT, f64::from(rect.height)),
        ] {
            self.write(node, key, TreeValue::Double(value));
        }
        self.publish_seat_screen();
    }

    /// Publishes what an output is beyond its rectangle to its screen node: the maker and model, the mode as
    /// `WxH@Hz`, the scale, the transform and whether it is the primary output. Each value that differs from what
    /// the node holds is stored and announced as a `set`; an output with no screen node yet publishes nothing.
    pub fn set_output_info(&mut self, output: OutputId, info: &ScreenInfo) {
        let Some(node) = self.screens.get(&output).copied() else {
            return;
        };
        let values = [
            (member::screen::MAKE, TreeValue::Text(info.make.clone())),
            (member::screen::MODEL, TreeValue::Text(info.model.clone())),
            (member::screen::MODE, TreeValue::Text(info.mode.clone())),
            (member::screen::OUTPUT_SCALE, TreeValue::Double(info.scale)),
            (member::screen::SUPERSAMPLE, TreeValue::Double(info.supersample)),
            (member::screen::EFFECTIVE_SCALE, TreeValue::Double(info.effective_scale)),
            (
                member::screen::TRANSFORM,
                TreeValue::Text(info.transform.name().to_owned()),
            ),
            (member::screen::PRIMARY, TreeValue::Bool(info.primary)),
            (member::screen::ENABLED, TreeValue::Bool(info.enabled)),
            (member::screen::CONNECTOR, TreeValue::Text(info.connector.clone())),
            (member::screen::IDENTITY, TreeValue::Text(info.identity.clone())),
            (member::screen::MIRROR_OF, TreeValue::Text(info.mirror_of.clone())),
        ];
        for (key, value) in values {
            self.write(node, key, value);
        }
    }

    /// Publishes the strips reserved on an output (its layer surfaces' and the plugins', added up) to its screen node's
    /// `reserved` (top, right, bottom, left), announced as a `set` only when it differs from what the node holds. An output
    /// with no screen node yet publishes nothing.
    pub fn set_output_reserved(&mut self, output: OutputId, reserved: Insets) {
        let Some(node) = self.screens.get(&output).copied() else {
            return;
        };
        let sides = [reserved.top, reserved.right, reserved.bottom, reserved.left].map(f64::from);
        self.write(node, member::screen::RESERVED, TreeValue::ListDouble(sides.to_vec()));
    }

    /// Publishes the bytes an output's renderer holds, and the bytes capture keeps of its last frame, to its screen
    /// node: `gpu_memory_*` in bytes, each announced as a `set` only when it differs from what the node holds, so a
    /// steady session publishes nothing. `session` is the memory budget's view of the whole session
    /// (`gpu_memory_clients_bytes`, `gpu_memory_budget_bytes`, `gpu_memory_refused_total`,
    /// `gpu_memory_evicted_total`), the same on every output's node. An output with no screen node yet publishes
    /// nothing.
    pub fn set_output_memory(
        &mut self,
        output: OutputId,
        footprint: &Footprint,
        capture_cache: u64,
        session: &SessionMemory,
    ) {
        let Some(node) = self.screens.get(&output).copied() else {
            return;
        };
        let total = footprint.total().saturating_add(capture_cache);
        let values = [
            (member::screen::GPU_MEMORY_TARGET_BYTES, footprint.target),
            (member::screen::GPU_MEMORY_SCRATCH_BYTES, footprint.scratch),
            (member::screen::GPU_MEMORY_STAGING_BYTES, footprint.staging),
            (member::screen::GPU_MEMORY_VIEWS_BYTES, footprint.views),
            (member::screen::GPU_MEMORY_CAPTURE_BYTES, capture_cache),
            (member::screen::GPU_MEMORY_BYTES, total),
            (member::screen::GPU_MEMORY_CLIENTS_BYTES, session.clients),
            (member::screen::GPU_MEMORY_BUDGET_BYTES, session.budget),
            (member::screen::GPU_MEMORY_REFUSED_TOTAL, session.refused),
            (member::screen::GPU_MEMORY_EVICTED_TOTAL, session.evicted),
        ];
        for (key, bytes) in values {
            // Bytes are published as doubles like every other number on the tree; a count below 2^53 is exact.
            self.write(node, key, TreeValue::Double(bytes as f64));
        }
    }

    /// What the screen node of `output` last published about GPU memory (`set_output_memory`); all zero when it has none.
    #[must_use]
    pub fn output_memory(&self, output: OutputId) -> OutputMemory {
        let Some(node) = self.screens.get(&output).copied() else {
            return OutputMemory::default();
        };
        let bytes = |key: &str| self.scene.number(node, key).map_or(0, |value| value as u64);
        OutputMemory {
            target: bytes(member::screen::GPU_MEMORY_TARGET_BYTES),
            scratch: bytes(member::screen::GPU_MEMORY_SCRATCH_BYTES),
            staging: bytes(member::screen::GPU_MEMORY_STAGING_BYTES),
            views: bytes(member::screen::GPU_MEMORY_VIEWS_BYTES),
            capture: bytes(member::screen::GPU_MEMORY_CAPTURE_BYTES),
            total: bytes(member::screen::GPU_MEMORY_BYTES),
            clients: bytes(member::screen::GPU_MEMORY_CLIENTS_BYTES),
            budget: bytes(member::screen::GPU_MEMORY_BUDGET_BYTES),
            refused: bytes(member::screen::GPU_MEMORY_REFUSED_TOTAL),
            evicted: bytes(member::screen::GPU_MEMORY_EVICTED_TOTAL),
        }
    }

    /// Publishes what draws an output to its screen node: `renderer_kind`, `renderer_api_version`, `renderer_device`,
    /// `renderer_driver` and `renderer_driver_info`, as the driver reports them. Answers whether the node exists; an
    /// output with no screen node yet publishes nothing.
    pub fn set_output_renderer(
        &mut self,
        output: OutputId,
        identity: &gnoblin_render_frame::identity::RendererIdentity,
    ) -> bool {
        let Some(node) = self.screens.get(&output).copied() else {
            return false;
        };
        let values = [
            (member::screen::RENDERER_KIND, identity.kind),
            (member::screen::RENDERER_API_VERSION, identity.api_version.as_str()),
            (member::screen::RENDERER_DEVICE, identity.device.as_str()),
            (member::screen::RENDERER_DRIVER, identity.driver.as_str()),
            (member::screen::RENDERER_DRIVER_INFO, identity.driver_info.as_str()),
        ];
        for (key, text) in values {
            self.write(node, key, TreeValue::Text(text.to_owned()));
        }
        true
    }

    /// Whether some output has damage waiting for its next frame ([`Scene::damage_pending`]). A commit that asks for a
    /// frame callback and leaves none (what it changed lies off every output) has its callback answered without a frame.
    #[must_use]
    pub fn damage_pending(&self) -> bool {
        self.scene.damage_pending()
    }

    /// Damages an output in full, so its next frame repaints every pixel.
    ///
    /// A caller that drew something the scene does not know about — a session lock
    /// cover, and the reveal that takes it down — needs the output painted again
    /// even though no window moved.
    pub fn damage_output(&mut self, output: OutputId) {
        self.scene.damage_output(output);
    }

    /// Damages what a frame hook that asked for the next frame of `output` animates, so that frame is drawn: the nodes a
    /// mesh bends, where they draw ([`Scene::bent_areas`]), when one of them is on the output. The hook's own writes damage
    /// what they change when they land; this keeps frames coming between them. A hook that bends nothing on the output
    /// animates nothing the scene can place, and has the whole output damaged.
    pub fn damage_for_frame_hook(&mut self, output: OutputId) {
        let Some(shown) = self.scene.outputs().get(&output).copied() else {
            return;
        };
        match self.scene.bent_areas() {
            Some(areas) if areas.iter().any(|area| area.intersection(shown).is_some()) => {
                for area in areas {
                    self.scene.damage_rect(area);
                }
            }
            _ => self.scene.damage_output(output),
        }
    }

    /// Sets where the cursor is drawn, in global layout coordinates, or hides it with
    /// `None`. The old and new rectangles are damaged when they differ. `redraw` damages
    /// them even when the rectangle did not move, for a change of shape, which paints the
    /// same place with other pixels.
    pub fn set_cursor(&mut self, cursor: Option<Rect>, redraw: bool) {
        if cursor == self.cursor && !redraw {
            return;
        }
        for rect in [self.cursor, cursor].into_iter().flatten() {
            self.scene.damage_rect(rect);
        }
        self.cursor = cursor;
    }

    /// Sets where a client's drag icon (`wl_data_device.start_drag`) is drawn, in global layout coordinates, or `None`
    /// when none is up. The icon has no node (it is drawn over the frame by the protocol engine, as the cursor is), so
    /// what the composer keeps is its rectangle: the old and new ones are damaged when they differ, and `redraw` damages
    /// them even when it did not move, for a commit that changed the icon's pixels in place.
    pub fn set_drag_icon(&mut self, icon: Option<Rect>, redraw: bool) {
        if icon == self.drag_icon && !redraw {
            return;
        }
        for rect in [self.drag_icon, icon].into_iter().flatten() {
            self.scene.damage_rect(rect);
        }
        self.drag_icon = icon;
    }

    /// Notes that a frame was asked of `output` in this iteration, so its damage is spent and not carried to the next.
    ///
    /// [`Composer::compose`] does it. A caller that describes an output another way (the lock's cover, a mirror) calls
    /// it itself, because that frame is drawn all the same.
    pub fn frame_asked(&self, output: OutputId) {
        self.asked.borrow_mut().insert(output);
    }

    /// Takes every output's damage for this iteration.
    ///
    /// It is taken once, not per output: the backend renders outputs one call at a
    /// time, and a second `take_damage` would find an empty scene and leave every
    /// output after the first stale.
    ///
    /// A window that shows a GPU buffer has no pixels a View can read, so a View of one is masked; see
    /// [`Composer::begin_frame_reading`].
    pub fn begin_frame(&mut self) {
        self.begin_frame_reading(&mut |_| None);
    }

    /// [`Composer::begin_frame`] for a session whose backend can read a client's GPU buffer: a View that is redrawn
    /// this frame shows the pixels `reader` returns for each window that shows one. The read happens only for a View
    /// that is stale, and a buffer `reader` answers `None` for is masked.
    pub fn begin_frame_reading(&mut self, reader: &mut ReadDmabuf<'_>) {
        // A node that follows its parent's size is placed for the size the frame shows, before anything of the frame is read.
        self.resolve_pins();
        let dirty = self.scene.take_dirty();
        self.note_first_draws(&dirty);
        self.publish_extents(&dirty);
        self.take_secure_scope();
        self.take_panel_cover();
        self.render_canvases();
        self.hold_frame_parts();
        // A change under the lock node dirties the node itself, which is how the lock cover knows to be drawn again.
        if self.lock_node.is_some_and(|lock| dirty.contains(&lock)) {
            self.lock_ui_changed = true;
        }
        let own_changes = self.scene.take_own_changes();
        self.render_views(&own_changes, reader);
        let mut damage = self.scene.take_damage();
        // What changed on an output nobody asked for a frame last time is still not on its screen.
        let carried = std::mem::take(&mut self.carried);
        if !carried.is_empty() {
            damage.absorb(carried, self.scene.outputs(), self.scene.damage_rect_limit());
        }
        self.damage = Some(damage);
    }

    /// The nodes among `nodes` a capture may not show: those the frame's secure scope holds.
    fn secure_nodes(&self, nodes: impl IntoIterator<Item = NodeId>) -> BTreeSet<NodeId> {
        nodes
            .into_iter()
            .filter(|node| self.secure_scope.contains(node))
            .collect()
    }

    /// Every node that is secure: a window the plugin or a rule marked, a node whose own `secure` value is true, and
    /// everything below either. A secure subtree is secure as a whole, wherever a reader stands in it: a View of a
    /// node that lies below a secure one reads secure content though the View's own source holds no mark, and a View
    /// that is itself below a secure node is a secure layer.
    ///
    /// This is the one answer to "is this node secure". The layers a frame marks (windows and their surfaces,
    /// canvases, Views) and the redaction of a View's capture, on the CPU and on the GPU, all take it from the scope
    /// [`Composer::take_secure_scope`] keeps, so no path decides it for itself.
    fn find_secure(&self) -> BTreeSet<NodeId> {
        let marked_windows = self
            .windows
            .values()
            .filter(|entry| entry.secure)
            .filter_map(|entry| entry.node);
        let marked_nodes = self.scene.node_ids().filter(|node| {
            matches!(
                self.scene.value(*node, member::node::SECURE),
                Some(TreeValue::Bool(true))
            )
        });
        let mut scope = BTreeSet::new();
        for root in marked_windows.chain(marked_nodes) {
            // An ancestor that is marked has taken the subtree already.
            if !scope.contains(&root) {
                scope.extend(self.subtree(root));
            }
        }
        scope
    }

    /// Finds the frame's secure scope and damages the nodes whose answer changed since the last one, so the frame a
    /// capture reads is drawn again with the new mark: a mark changes what a capture shows and not the pixels on
    /// screen, so nothing else would redraw it.
    fn take_secure_scope(&mut self) {
        let scope = self.find_secure();
        let changed: Vec<NodeId> = scope.symmetric_difference(&self.secure_scope).copied().collect();
        for node in changed {
            if let Some(placed) = self.scene.absolute_bounds(node) {
                self.scene.damage_rect(placed);
            }
        }
        self.secure_scope = scope;
    }

    /// Finds the outputs a fullscreen window covers the panel level of, and damages an output whose answer changed, so the
    /// panels come back (or go) in the next frame: the window's own change damages its rectangle, but a change of focus
    /// changes the answer and damages nothing.
    fn take_panel_cover(&mut self) {
        let covered = self.find_panel_cover();
        let changed: Vec<OutputId> = covered.symmetric_difference(&self.panel_cover).copied().collect();
        for output in changed {
            self.scene.damage_output(output);
        }
        self.panel_cover = covered;
    }

    /// The outputs whose panel level a fullscreen window covers: the topmost window drawn on the output is fullscreen, and
    /// no other window drawn on the output has the keyboard (a window that takes the focus from the fullscreen one brings
    /// the panels back, so its client can be reached). A window is on the output it overlaps most; one that is hidden,
    /// minimised or closing is not drawn and decides nothing.
    fn find_panel_cover(&self) -> BTreeSet<OutputId> {
        let flag = |node: NodeId, key: &str| matches!(self.scene.value(node, key), Some(TreeValue::Bool(true)));
        // The topmost window of each output: whether it is fullscreen, and whether it has the keyboard.
        let mut top: BTreeMap<OutputId, (bool, bool)> = BTreeMap::new();
        let mut under_focused: BTreeSet<OutputId> = BTreeSet::new();
        for window in self.paint_order().iter().rev() {
            let Some(entry) = self.windows.get(window) else {
                continue;
            };
            let Some(node) = entry.node else {
                continue;
            };
            if entry.closing.is_some() || !self.shown_in_tree(node) || flag(node, member::window::MINIMISED) {
                continue;
            }
            let Some(output) = self
                .scene
                .absolute_bounds(node)
                .and_then(|placed| self.output_of(placed))
            else {
                continue;
            };
            let focused = flag(node, member::window::FOCUSED);
            match top.get(&output) {
                Some((_, top_focused)) => {
                    if focused && !top_focused {
                        under_focused.insert(output);
                    }
                }
                None => {
                    top.insert(output, (flag(node, member::window::FULLSCREEN), focused));
                }
            }
        }
        top.into_iter()
            .filter(|(output, (fullscreen, _))| *fullscreen && !under_focused.contains(output))
            .map(|(output, _)| output)
            .collect()
    }

    /// The output a rectangle of the global plane is mostly on, or `None` when it is on none.
    fn output_of(&self, placed: Rect) -> Option<OutputId> {
        self.scene
            .outputs()
            .iter()
            .filter_map(|(output, rect)| Some((*output, placed.intersection(*rect)?.area())))
            .max_by_key(|(_, area)| *area)
            .map(|(output, _)| output)
    }

    /// Whether a fullscreen window covers the panel level of `output` ([`Stratum::is_covered_by_fullscreen`]): the frame
    /// leaves those strata out and the pointer does not find them, as of the last frame ([`Composer::begin_frame`]).
    #[must_use]
    pub fn panels_covered(&self, output: OutputId) -> bool {
        self.panel_cover.contains(&output)
    }

    /// [`Composer::panels_covered`] for the output a point of the global plane is on.
    #[must_use]
    pub fn panels_covered_at(&self, point: PointF) -> bool {
        !self.panel_cover.is_empty()
            && self.scene.outputs().iter().any(|(output, rect)| {
                self.panel_cover.contains(output)
                    && point.x >= f64::from(rect.x)
                    && point.y >= f64::from(rect.y)
                    && point.x < f64::from(rect.x) + f64::from(rect.width)
                    && point.y < f64::from(rect.y) + f64::from(rect.height)
            })
    }

    /// Brings the secure scope up to date, as [`Composer::take_secure_scope`] does, and answers the nodes it newly
    /// holds, so the frame's tree work can end a capture of one of them before the frame's replies go out.
    pub fn take_newly_secure(&mut self) -> BTreeSet<NodeId> {
        let newly = self.find_secure().difference(&self.secure_scope).copied().collect();
        self.take_secure_scope();
        newly
    }

    /// Whether `root`, a node below it, or the source a View at `root` draws, is among `nodes`.
    pub fn reaches(&self, root: NodeId, nodes: &BTreeSet<NodeId>) -> bool {
        std::iter::once(root)
            .chain(self.scene.source(root))
            .any(|node| self.subtree(node).iter().any(|below| nodes.contains(below)))
    }

    /// Whether `output` shows one of `nodes`: a node below its screen, or one whose bounds overlap the output's
    /// rectangle. A window is a root node, not a child of the screen, so the bounds are what places it on an output.
    pub fn reaches_output(&self, output: OutputId, nodes: &BTreeSet<NodeId>) -> bool {
        let Some(screen) = self.screen_node(output) else {
            return false;
        };
        if self.reaches(screen, nodes) {
            return true;
        }
        let Some(area) = self.scene.absolute_bounds(screen) else {
            return false;
        };
        nodes.iter().any(|node| {
            self.scene
                .absolute_bounds(*node)
                .is_some_and(|bounds| bounds.intersects(area))
        })
    }

    /// Whether `node` is `root` or below it.
    fn is_within(&self, node: NodeId, root: NodeId) -> bool {
        let mut current = Some(node);
        while let Some(id) = current {
            if id == root {
                return true;
            }
            current = self.scene.parent(id);
        }
        false
    }

    /// `root` and every node below it.
    fn subtree(&self, root: NodeId) -> Vec<NodeId> {
        let mut nodes = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            nodes.push(node);
            stack.extend(self.scene.children(node).unwrap_or(&[]));
        }
        nodes
    }

    /// Runs `f` against the scene the composer draws from. The tree's frame work edits it
    /// here, before [`Composer::begin_frame`] takes the damage, so the edits draw this frame.
    pub fn with_scene<R>(&mut self, f: impl FnOnce(&mut Scene) -> R) -> R {
        f(&mut self.scene)
    }

    /// Ends the iteration. The damage of an output a frame was asked of is spent; the damage of one nobody asked is kept
    /// for the next iteration, because the next frame is drawn from the damage and would otherwise miss the change.
    pub fn end_frame(&mut self) {
        let asked = std::mem::take(&mut *self.asked.borrow_mut());
        if let Some(mut damage) = self.damage.take() {
            damage.outputs.retain(|entry| !asked.contains(&entry.output));
            self.carried = damage;
        }
        let later = self.take_frame_value_later();
        if !later.is_empty() {
            self.carried
                .absorb(later, self.scene.outputs(), self.scene.damage_rect_limit());
        }
    }

    /// Starts drawing a window.
    pub fn insert_window(&mut self, window: WindowId, geometry: Rect) {
        if self.windows.contains_key(&window) {
            // A window shown again while its unmap fades (an X11 window mapping again) keeps its
            // node and stops fading, as a Wayland window's commit does.
            self.cancel_hide_fade(window);
            self.place_window(window, geometry);
            return;
        }
        self.windows.insert(
            window,
            WindowNode {
                // Attached when content arrives, so a window's node identity never
                // changes for the rest of its life.
                node: None,
                geometry,
                surface_offset: (0, 0),
                geometry_size: None,
                transform: VisualTransform::IDENTITY,
                visible: true,
                secure: false,
                content: None,
                surface_alpha: 1.0,
                rule_opacity: 1.0,
                plugin_opacity: 1.0,
                plugin_scale: 1.0,
                plugin_offset: (0.0, 0.0),
                applied_base: None,
                buffer: None,
                closing: None,
                title: String::new(),
                app_id: String::new(),
                published_state: None,
                published_unresponsive: false,
                parent: None,
                published_parent: None,
                from_launcher: false,
                published_from_launcher: false,
                kind: "normal",
                published_kind: "normal",
                x11: None,
                published_x11: false,
                decoration: (DecorationWanted::Unset, WindowDecoration::Client),
                published_decoration: (DecorationWanted::Unset, WindowDecoration::Client),
                appmenu: (String::new(), String::new()),
                published_appmenu: (String::new(), String::new()),
                blur_region: Vec::new(),
                published_blur_region: Vec::new(),
                size_hints: Vec::new(),
                published_size_hints: Vec::new(),
                published_committed: Vec::new(),
                applied_size: None,
                asked_size: None,
                published_geometry: None,
                hit_extent: None,
                applied_extents: (None, None),
                toplevel: None,
                tree: SurfaceTree::default(),
                track: ContentTrack::new(),
                snapshot_key: None,
                placing: None,
                held: held_edges::HeldEdges::default(),
                presenting: false,
                dissolve: None,
            },
        );
        self.order.push(window);
        self.sync(window, false);
    }

    /// Sets the rectangle a window takes hits over beyond its own geometry, in surface-local pixels, or clears it.
    /// It changes what the pointer and touch reach and draws nothing.
    pub fn set_window_hit_extent(&mut self, window: WindowId, extent: Option<Rect>) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.hit_extent = extent;
        self.apply_extents(window);
    }

    /// The size of a window's node: the window geometry the client set, or the whole surface while it set none.
    fn frame_size(entry: &WindowNode, content: Content) -> Size {
        entry
            .geometry_size
            .filter(|size| !size.is_empty())
            .unwrap_or(content.size)
    }

    /// Where a window's whole buffer lies in its node's plane and the rectangle of the node, when they are not the
    /// same: a window whose client draws outside its window geometry. `None` when the buffer is the window.
    fn own_placement(entry: &WindowNode) -> Option<(Rect, Rect)> {
        let content = entry.content?;
        let frame = Rect::from_size(Self::frame_size(entry, content));
        let (x, y) = entry.surface_offset;
        let local = Rect::new(-x, -y, content.size.width, content.size.height);
        (local != frame).then_some((local, frame))
    }

    /// Brings the node's draw and hit extents to what the window's surface needs. The node is the window geometry
    /// and its surface is placed at the geometry's offset inside it, so the buffer is drawn over a rectangle that
    /// starts at the negated offset and runs as far as the buffer does, and the surface tree is hit over the tree's
    /// bounds moved into the same plane.
    fn apply_extents(&mut self, window: WindowId) {
        // The pointer reaches a subsurface the plugin moved too, wherever it put it.
        let placed = self.placed_tree_extent(window);
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let (Some(node), Some(content)) = (entry.node, entry.content) else {
            return;
        };
        let scale = self
            .windows
            .get(&window)
            .map_or((1.0, 1.0), |entry| self.presented_scale(entry));
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let frame = match (scale, self.scene.bounds(node)) {
            ((1.0, 1.0), _) | (_, None) => Rect::from_size(Self::frame_size(entry, content)),
            (_, Some(bounds)) => Rect::from_size(bounds.size()),
        };
        let (x, y) = entry.surface_offset;
        let draw = Self::own_placement(entry).map(|(local, _)| present::stretched(local, scale));
        let hit = entry
            .hit_extent
            .map(|extent| present::stretched(extent.translate(-x, -y), scale))
            .map_or(placed, |extent| {
                Some(placed.map_or(extent, |placed| extent.union(placed)))
            })
            .filter(|extent| *extent != frame);
        let (applied_draw, applied_hit) = entry.applied_extents;
        entry.applied_extents = (draw, hit);
        if applied_draw != draw {
            let _ = self.scene.set_draw_extent(node, draw);
        }
        if applied_hit != hit {
            let _ = self.scene.set_hit_extent(node, hit);
        }
    }

    /// Stops drawing a window, damaging what it held.
    pub fn remove_window(&mut self, window: WindowId) {
        let Some(entry) = self.windows.remove(&window) else {
            return;
        };
        self.cancel_tracks(window);
        if let Some(node) = entry.node {
            self.drop_node(node);
        }
        self.order.retain(|candidate| *candidate != window);
        self.lingering.remove(&window);
        // A dialog whose parent is gone has no parent: the plugin is told, as it is of any other change.
        self.publish_dialogs_of(window);
    }

    /// Publishes a window node's position and size to the tree, when they changed since the last
    /// publish. The rectangle is the window geometry: its origin and its size, whatever the buffer the client draws
    /// around it.
    ///
    /// While the plugin host holds the tree its placement stands, so the position is not published and
    /// the tree is treated as not knowing it: the next publish after the hold writes it.
    fn publish_geometry(&mut self, window: WindowId) {
        let holds = self.scene.holder_attached();
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let (Some(node), Some(content)) = (entry.node, entry.content) else {
            return;
        };
        let size = Self::frame_size(entry, content);
        // The size the client drew, while it is not the width and height the node holds (a size the plugin wrote that the client
        // drew smaller, as a terminal draws whole character cells); empty once the client draws what the node holds, which is
        // every commit of a client that draws the size it is asked for, so such a window is never written here.
        let held = |key: &str| match self.scene.value(node, key) {
            Some(TreeValue::Double(value)) => Some(*value),
            _ => None,
        };
        let drawn = [f64::from(size.width), f64::from(size.height)];
        let committed = if held(member::node::WIDTH) == Some(drawn[0]) && held(member::node::HEIGHT) == Some(drawn[1]) {
            Vec::new()
        } else {
            drawn.to_vec()
        };
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if entry.published_committed != committed {
            entry.published_committed.clone_from(&committed);
            self.write(node, member::window::COMMITTED_SIZE, TreeValue::ListDouble(committed));
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let presenting = entry.presenting;
        let mut values = [
            f64::from(entry.geometry.x),
            f64::from(entry.geometry.y),
            f64::from(size.width),
            f64::from(size.height),
        ];
        let mut published = entry.published_geometry.unwrap_or([f64::NAN; 4]);
        if presenting {
            // The tree keeps the size the plugin wrote while the window presents; the size the client drew is its `committed_size`.
            for index in [2, 3] {
                if published[index].is_nan() {
                    published[index] = values[index];
                } else {
                    values[index] = published[index];
                }
            }
        }
        if holds {
            published[0] = f64::NAN;
            published[1] = f64::NAN;
        }
        self.write_rect(node, &mut published, values, if holds { 2 } else { 0 });
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.published_geometry = Some(published);
        }
    }

    /// Writes a window's focus and window-manager state (`focused`, `fullscreen`, `maximised`,
    /// `minimised`) to its node, publishing each that changed, when any of them changes. While a plugin holds the
    /// tree only `focused` is written: the other three are the plugin's to write, and writing its own
    /// values back would only make its next transaction stale.
    pub fn set_window_state(&mut self, window: WindowId, state: [bool; 4]) {
        let holds = self.scene.holder_attached();
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        // A window with no node yet is published once it has one, at the first call after it is made.
        let Some(node) = entry.node else {
            return;
        };
        if entry.published_state == Some(state) {
            return;
        }
        entry.published_state = Some(state);
        for (index, (key, value)) in [
            member::window::FOCUSED,
            member::window::FULLSCREEN,
            member::window::MAXIMISED,
            member::window::MINIMISED,
        ]
        .into_iter()
        .zip(state)
        .enumerate()
        {
            if holds && index > 0 {
                continue;
            }
            self.write(node, key, TreeValue::Bool(value));
        }
    }

    /// Publishes whether the window's client has stopped answering its liveness pings, as the node's `unresponsive`,
    /// when that changed. A window with no node yet is published once it has one: nothing is recorded until then, and
    /// a window that gets a node while marked reports it on the next call.
    pub fn set_window_unresponsive(&mut self, window: WindowId, unresponsive: bool) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(node) = entry.node else {
            return;
        };
        if entry.published_unresponsive == unresponsive {
            return;
        }
        entry.published_unresponsive = unresponsive;
        self.write(node, member::window::UNRESPONSIVE, TreeValue::Bool(unresponsive));
    }

    /// Records the window `window` is a dialog of (`xdg_toplevel.set_parent` or xdg-foreign), or that it has none, and
    /// publishes it as the node's `parent_window`. A parent that has no node yet is published when it gets one.
    pub fn set_window_parent(&mut self, window: WindowId, parent: Option<WindowId>) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if entry.parent == parent {
            return;
        }
        entry.parent = parent;
        self.publish_relations(window);
    }

    /// Marks the window as opened on a token a launcher minted, and publishes it as the node's `from_launcher`. The
    /// mark stays for the life of the window.
    pub fn set_window_from_launcher(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if entry.from_launcher {
            return;
        }
        entry.from_launcher = true;
        self.publish_relations(window);
    }

    /// Records what kind of toplevel the window is (`normal`, `dialog` or `modal`) and publishes it as the node's `kind`.
    pub fn set_window_kind(&mut self, window: WindowId, kind: &'static str) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.kind = kind;
        self.publish_relations(window);
    }

    /// Marks the window as an X11 client's, with the class and instance of its `WM_CLASS`, and publishes them as the node's
    /// `xwayland`, `x11_class` and `x11_instance`. The mark stays for the life of the window.
    pub fn set_window_x11(&mut self, window: WindowId, class: &str, instance: &str) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if entry.x11.is_some() {
            return;
        }
        entry.x11 = Some((class.to_owned(), instance.to_owned()));
        self.publish_relations(window);
    }

    /// Records what a window's client asked of `xdg-decoration` and what the compositor answered, and publishes both
    /// to the node's `decoration_wanted` and `decoration` when they changed. A window with no node yet is published
    /// once it has one.
    pub fn set_window_decoration(&mut self, window: WindowId, wanted: DecorationWanted, decoration: WindowDecoration) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.decoration = (wanted, decoration);
        self.publish_decoration(window);
    }

    /// What a window's client asked of `xdg-decoration` and what the compositor answered, as the composer holds it.
    #[must_use]
    pub fn window_decoration(&self, window: WindowId) -> Option<(DecorationWanted, WindowDecoration)> {
        self.windows.get(&window).map(|entry| entry.decoration)
    }

    /// Records the DBus address of a window's application menu (`org_kde_kwin_appmenu`) and publishes it to the node's
    /// `appmenu_service` and `appmenu_path` when it changed. An empty service and path is no menu, which is the schema's
    /// default, so a client that releases its appmenu object leaves the node as it was before.
    pub fn set_window_appmenu(&mut self, window: WindowId, service: &str, path: &str) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.appmenu = (service.to_owned(), path.to_owned());
        self.publish_appmenu(window);
    }

    /// The DBus service and object path of a window's application menu, empty while it has none.
    #[must_use]
    pub fn window_appmenu(&self, window: WindowId) -> Option<(&str, &str)> {
        self.windows
            .get(&window)
            .map(|entry| (entry.appmenu.0.as_str(), entry.appmenu.1.as_str()))
    }

    /// Publishes a window's `appmenu_service` and `appmenu_path` when they differ from what its node holds.
    fn publish_appmenu(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(node) = entry.node else {
            return;
        };
        let mut changes = Vec::new();
        if entry.appmenu.0 != entry.published_appmenu.0 {
            changes.push((member::window::APPMENU_SERVICE, entry.appmenu.0.clone()));
        }
        if entry.appmenu.1 != entry.published_appmenu.1 {
            changes.push((member::window::APPMENU_PATH, entry.appmenu.1.clone()));
        }
        entry.published_appmenu = entry.appmenu.clone();
        for (key, text) in changes {
            self.write(node, key, TreeValue::Text(text));
        }
    }

    /// Records the blur region a window's client committed (`x`, `y`, `width`, `height` per rectangle, from the window
    /// geometry's top-left) and publishes it to the node's `blur_region` when it changed. Empty is no region, which is the
    /// schema's default.
    pub fn set_window_blur_region(&mut self, window: WindowId, region: Vec<f64>) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.blur_region = region;
        self.publish_blur_region(window);
    }

    /// Publishes a window's `blur_region` when it differs from what its node holds.
    fn publish_blur_region(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(node) = entry.node else {
            return;
        };
        if entry.blur_region == entry.published_blur_region {
            return;
        }
        entry.published_blur_region.clone_from(&entry.blur_region);
        let region = entry.blur_region.clone();
        self.write(node, member::window::BLUR_REGION, TreeValue::ListDouble(region));
    }

    /// Records the sizes a window's client says it can be drawn at (`min_width`, `min_height`, `max_width`, `max_height`,
    /// `base_width`, `base_height`, `width_step`, `height_step`, 0 for none) and publishes them to the node's `size_hints` when
    /// they changed. Hints that are all 0 are none, which is the schema's default (`[]`).
    pub fn set_window_size_hints(&mut self, window: WindowId, hints: [f64; 8]) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.size_hints = if hints.iter().all(|hint| *hint == 0.0) {
            Vec::new()
        } else {
            hints.to_vec()
        };
        self.publish_size_hints(window);
    }

    /// Publishes a window's `size_hints` when they differ from what its node holds.
    fn publish_size_hints(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(node) = entry.node else {
            return;
        };
        if entry.size_hints == entry.published_size_hints {
            return;
        }
        entry.published_size_hints.clone_from(&entry.size_hints);
        let hints = entry.size_hints.clone();
        self.write(node, member::window::SIZE_HINTS, TreeValue::ListDouble(hints));
    }

    /// Publishes a window's `decoration_wanted` and `decoration` when they differ from what its node holds.
    fn publish_decoration(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(node) = entry.node else {
            return;
        };
        let (wanted, decoration) = entry.decoration;
        let (published_wanted, published_decoration) = entry.published_decoration;
        entry.published_decoration = entry.decoration;
        let mut changes = Vec::new();
        if wanted != published_wanted {
            changes.push((member::window::DECORATION_WANTED, wanted.name()));
        }
        if decoration != published_decoration {
            changes.push((member::window::DECORATION, decoration.name()));
        }
        for (key, text) in changes {
            self.write(node, key, TreeValue::Text(text.to_owned()));
        }
    }

    /// Publishes the node references and marks a window's record holds: `parent_window` as the parent's node (none
    /// while the parent has no node), `from_launcher`, `kind` and the X11 identity. Only a change is published, and a window
    /// with no node waits.
    fn publish_relations(&mut self, window: WindowId) {
        let parent_node = self
            .windows
            .get(&window)
            .and_then(|entry| entry.parent)
            .and_then(|parent| self.windows.get(&parent))
            .and_then(|parent| parent.node);
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(node) = entry.node else {
            return;
        };
        let parent_changed = entry.published_parent != parent_node;
        entry.published_parent = parent_node;
        let launched = entry.from_launcher && !entry.published_from_launcher;
        entry.published_from_launcher |= launched;
        let kind = (entry.kind != entry.published_kind).then_some(entry.kind);
        entry.published_kind = entry.kind;
        let x11 = entry.x11.clone().filter(|_| !entry.published_x11);
        entry.published_x11 |= x11.is_some();
        if parent_changed {
            self.write(node, member::window::PARENT_WINDOW, TreeValue::Node(parent_node));
        }
        if launched {
            self.write(node, member::window::FROM_LAUNCHER, TreeValue::Bool(true));
        }
        if let Some(kind) = kind {
            self.write(node, member::window::KIND, TreeValue::Text(kind.to_owned()));
        }
        if let Some((class, instance)) = x11 {
            self.write(node, member::window::XWAYLAND, TreeValue::Bool(true));
            self.write(node, member::window::X11_CLASS, TreeValue::Text(class));
            self.write(node, member::window::X11_INSTANCE, TreeValue::Text(instance));
        }
    }

    /// Publishes the relation of every window that is a dialog of `parent`, now that its node exists or is gone.
    fn publish_dialogs_of(&mut self, parent: WindowId) {
        let dialogs: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|(_, entry)| entry.parent == Some(parent))
            .map(|(window, _)| *window)
            .collect();
        for dialog in dialogs {
            self.publish_relations(dialog);
        }
    }

    /// The `[fullscreen, maximised, minimised]` flags the plugin holds on a window's node, or
    /// `None` while no plugin host holds the tree or the window has no node. While the plugin holds the
    /// tree these three are the plugin's to write, so they are read from the node and never
    /// published over it.
    #[must_use]
    pub fn plugin_window_flags(&self, window: WindowId) -> Option<[bool; 3]> {
        if !self.scene.holder_attached() {
            return None;
        }
        let node = self.windows.get(&window)?.node?;
        let flag = |key: &str| matches!(self.scene.value(node, key), Some(TreeValue::Bool(true)));
        Some([
            flag(member::window::FULLSCREEN),
            flag(member::window::MAXIMISED),
            flag(member::window::MINIMISED),
        ])
    }

    /// The edges the plugin wrote to the window node's `tiled_edges`, as `[left, right, top, bottom]`. Only the plugin writes
    /// it, so a session with no plugin tells no window an edge is tiled.
    #[must_use]
    pub fn plugin_window_tiled_edges(&self, window: WindowId) -> [bool; 4] {
        let mut edges = [false; 4];
        if !self.scene.holder_attached() {
            return edges;
        }
        let Some(node) = self.windows.get(&window).and_then(|entry| entry.node) else {
            return edges;
        };
        if let Some(TreeValue::ListText(named)) = self.scene.value(node, member::window::TILED_EDGES) {
            for (at, edge) in ["left", "right", "top", "bottom"].into_iter().enumerate() {
                edges[at] = named.iter().any(|named| named == edge);
            }
        }
        edges
    }

    /// Whether the plugin marked the window's node `tiled`. Only the plugin writes it, so a session with no plugin
    /// holds every window untiled.
    #[must_use]
    pub fn plugin_window_tiled(&self, window: WindowId) -> bool {
        if !self.scene.holder_attached() {
            return false;
        }
        let Some(node) = self.windows.get(&window).and_then(|entry| entry.node) else {
            return false;
        };
        matches!(
            self.scene.value(node, member::window::TILED),
            Some(TreeValue::Bool(true))
        )
    }

    /// The size of a window's node: the window geometry the client last committed (the whole surface while it set
    /// none), or the size the plugin wrote since. This is the size an `xdg_toplevel.configure` asks for. `None` when
    /// the window has no node.
    #[must_use]
    pub fn window_node_size(&self, window: WindowId) -> Option<(u32, u32)> {
        self.target_node_size(window)
    }

    /// The size the client of `window` is asked to draw: the size the plugin last wrote on its node, or the size the client
    /// drew of its own once it answered the newest configure ([`Composer::set_window_asked_size`]). The node itself follows what
    /// the client drew, so a client behind the plugin's writes (a maximise motion's steps under load) has its node at a size the
    /// plugin has passed; asked that size again, it would draw it again. `None` until either has happened.
    #[must_use]
    pub fn window_asked_size(&self, window: WindowId) -> Option<(u32, u32)> {
        self.windows.get(&window)?.asked_size
    }

    /// Records the size the client of `window` is asked to draw: what its node holds now, read right after the plugin wrote
    /// its size, or after the client drew its own size for the newest configure.
    pub fn set_window_asked_size(&mut self, window: WindowId) {
        let size = self.window_node_size(window);
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.asked_size = size;
        }
    }

    /// Stores a window's title and app id for its node's read-only texts. Each one that changes
    /// while the window has a node is published to the tree as a `set`.
    pub fn set_window_text(&mut self, window: WindowId, title: &str, app_id: &str) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let mut changed = Vec::new();
        if entry.title != title {
            entry.title = title.to_owned();
            changed.push((member::window::TITLE, entry.title.clone()));
        }
        if entry.app_id != app_id {
            entry.app_id = app_id.to_owned();
            changed.push((member::window::APP_ID, entry.app_id.clone()));
        }
        let Some(node) = entry.node else {
            return;
        };
        for (key, value) in changed {
            self.write(node, key, TreeValue::Text(value));
        }
    }

    /// Takes the tree changes made since the last take, in the order they happened.
    pub fn take_tree_changes(&mut self) -> Vec<TreeChange> {
        std::mem::take(&mut self.tree_changes)
    }

    /// Takes the window nodes created since the last take. Each is announced to the plugin once,
    /// when its node first exists with content.
    pub fn take_tree_ready(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.tree_ready)
    }

    /// Follows the plugin's hold on the tree. When the hold changed since the last check, every
    /// window is resynced: placed by the composer again, or left to the plugin. Returns whether
    /// the hold changed, which is when the windows' published places may be stale.
    pub fn follow_placement(&mut self) -> bool {
        let holds = self.scene.holder_attached();
        if holds == self.placing {
            return false;
        }
        self.placing = holds;
        if !holds {
            self.release_plugin_controls();
            self.release_surface_controls();
            self.release_all_placing();
        }
        let order = self.order.clone();
        for window in order {
            self.sync_animated(window);
        }
        true
    }

    /// The transform a window's node should reach. While the plugin host holds the tree, the node's
    /// x and y and its corner radius are the plugin's, so the target keeps them where they are:
    /// a style writes the radius to the node, and a retarget that put the window's own (zero) back
    /// would square the corners again at the next sync. Its depth, rotation and scale are the plugin's as well
    /// until the compositor places the window with new ones ([`WindowNode::applied_base`]): a client's commit
    /// would otherwise put a scale the plugin wrote, or one it is animating, back to the window's own for a frame.
    fn placed_target(&self, entry: &WindowNode) -> VisualTransform {
        let mut transform = Self::target(entry);
        if self.scene.holder_attached() {
            let current = entry.node.and_then(|node| self.scene.transform(node));
            let (x, y) = current.map_or((0.0, 0.0), |current| (current.base.offset.x, current.base.offset.y));
            transform.base.offset.x = x;
            transform.base.offset.y = y;
            if let Some(current) = current {
                transform.corner_radius = current.corner_radius;
                if entry
                    .applied_base
                    .is_some_and(|applied| same_depth_rotation_scale(&applied, &transform.base))
                {
                    transform.base.offset.z = current.base.offset.z;
                    transform.base.rotation = current.base.rotation;
                    transform.base.scale = current.base.scale;
                }
            }
        }
        transform
    }

    /// Stops drawing a window the client has destroyed, fading its last picture out.
    ///
    /// The picture is read from the window's buffer now, because the client may free that
    /// buffer once it has destroyed the window. A window with no picture to read, or with
    /// motion reduced, is removed at once, as [`Composer::remove_window`] does. A window that is
    /// already fading for an unmap keeps its fade, and is removed when the fade ends; one that lingers for an unmap
    /// (below) is removed when it is released. A window whose node asks to linger (`linger_ms`) keeps its node and its
    /// picture for the plugin instead (`linger.rs`).
    pub fn close_window(&mut self, window: WindowId) {
        if let Some(closing) = self.windows.get_mut(&window).and_then(|entry| entry.closing.as_mut()) {
            closing.on_end = CloseEnd::Remove;
            if self.lingering.contains_key(&window) {
                // The client destroys a window it unmapped: its popups and subsurfaces go with it, as they do for a window
                // the client destroys while it is mapped.
                self.drop_tree_nodes(window);
            }
            return;
        }
        if self.linger(window, CloseEnd::Remove) {
            return;
        }
        let closing = self.snapshot(window, CloseEnd::Remove);
        self.close_with_snapshot(window, closing);
    }

    /// Hides a window the client has unmapped, by committing no buffer: its last picture fades
    /// out, then its node goes, but the window stays known so a later map draws it again.
    ///
    /// The picture is read the same way [`Composer::close_window`] reads it. An unmap of a window
    /// that is already fading changes nothing. A window whose node asks to linger (`linger_ms`) keeps its node and its
    /// picture for the plugin instead, as a destroyed one does (`linger.rs`): a toolkit unmaps its window before it
    /// destroys it, and a client that exits has often done so, so the destroy that follows finds nothing left to keep.
    pub fn unmap_window(&mut self, window: WindowId) {
        if self.is_fading(window) {
            return;
        }
        if self.linger(window, CloseEnd::Hide) {
            return;
        }
        let closing = self.snapshot(window, CloseEnd::Hide);
        self.unmap_with_snapshot(window, closing);
    }

    /// Reads the picture a window keeps when it leaves: its buffer's pixels as it was drawn.
    /// `None` when there is no picture to read, or when motion is reduced or the plugin turned the compositor's own
    /// animations off, so the window is hidden or removed at once.
    fn snapshot(&self, window: WindowId, on_end: CloseEnd) -> Option<Closing> {
        if !self.builtin_motion_plays() || self.motion_policy.unmap_fade_ms == 0 {
            return None;
        }
        self.picture(window, on_end)
    }

    /// The window's last picture, whatever motion is set to: `None` when it has none to read.
    fn picture(&self, window: WindowId, on_end: CloseEnd) -> Option<Closing> {
        let entry = self.windows.get(&window)?;
        let source = entry.buffer.as_ref()?;
        let content = entry.content?;
        let source = match source {
            SurfaceSource::Buffer(buffer) => SurfaceSource::Snapshot(Arc::new(shm::readback(buffer).ok()?)),
            SurfaceSource::Snapshot(image) => SurfaceSource::Snapshot(Arc::clone(image)),
            // A GPU buffer has no CPU picture to copy, and needs none: the handle owns the plane descriptors, so it
            // outlives the client's `wl_buffer`, and the renderer that imported it draws it again for the fade.
            SurfaceSource::Dmabuf(dmabuf) => SurfaceSource::Dmabuf(dmabuf.clone()),
            // A window is never drawn from a View's texture or a buffer node's picture.
            SurfaceSource::View(_) | SurfaceSource::Picture(_) => return None,
        };
        Some(Closing {
            source,
            content,
            on_end,
        })
    }

    /// The body of [`Composer::close_window`]: fades the picture `closing` keeps, or removes
    /// the window when there is none.
    fn close_with_snapshot(&mut self, window: WindowId, closing: Option<Closing>) {
        let node = self.windows.get(&window).and_then(|entry| entry.node);
        match (closing, node) {
            (Some(closing), Some(node)) => self.fade_out(window, node, closing),
            _ => self.remove_window(window),
        }
    }

    /// The body of [`Composer::unmap_window`]: fades the picture `closing` keeps, or drops the
    /// window's content so its node goes at once.
    fn unmap_with_snapshot(&mut self, window: WindowId, closing: Option<Closing>) {
        if self.is_fading(window) {
            return;
        }
        let node = self.windows.get(&window).and_then(|entry| entry.node);
        match (closing, node) {
            (Some(closing), Some(node)) => self.fade_out(window, node, closing),
            _ => {
                if let Some(entry) = self.windows.get_mut(&window) {
                    entry.content = None;
                    entry.buffer = None;
                }
                self.sync(window, true);
            }
        }
    }

    /// Starts an unmap or destroy fade. The content and buffer are dropped, so the picture is the
    /// only pixels kept; the client commits again before the window is drawn from a buffer.
    fn fade_out(&mut self, window: WindowId, node: NodeId, closing: Closing) {
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.content = None;
            entry.buffer = None;
        }
        self.start_fade(window, node, closing);
    }

    /// Starts a window's fade. Its node keeps drawing `closing`'s picture while its opacity
    /// tweens to zero; the fade's end is applied by [`Composer::finish_fade`].
    ///
    /// The fade is an opacity track to zero on the window's node, so the scene damages the
    /// rectangle on every step and the frames repaint it until the track ends. The window's
    /// content is left as it is: a minimised window keeps it to draw when it is shown again.
    fn start_fade(&mut self, window: WindowId, node: NodeId, closing: Closing) {
        self.cancel_tracks(window);
        let on_end = closing.on_end;
        if on_end == CloseEnd::Remove {
            // The client is destroying the window, so the buffers of its popups and subsurfaces may go at any
            // moment: they leave with it rather than fading from pixels that may no longer be there.
            self.drop_tree_nodes(window);
        }
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.closing = Some(closing);
            entry.snapshot_key = Some(ContentTrack::snapshot_key());
        }
        let spec = TrackSpec {
            from: TrackStart::Current,
            duration_ms: self.motion_policy.unmap_fade_ms,
            easing: Easing::EaseOutCubic,
            ..TrackSpec::new(node, VisualProperty::Opacity, PropertyValue::number(0.0))
        };
        match self.motion.start(&mut self.scene, spec) {
            Ok(track) => {
                self.tracks.insert((window, VisualProperty::Opacity), track);
            }
            Err(_) => self.finish_fade(window, on_end),
        }
    }

    /// Applies a window's closing once its fade has ended: a destroyed window is forgotten, and
    /// an unmapped one loses its node but stays known.
    fn finish_fade(&mut self, window: WindowId, on_end: CloseEnd) {
        match on_end {
            CloseEnd::Remove => self.remove_window(window),
            CloseEnd::Hide => {
                if let Some(entry) = self.windows.get_mut(&window) {
                    entry.closing = None;
                }
                self.sync(window, false);
            }
        }
    }

    /// Whether a window is fading out after it was closed or unmapped.
    fn is_fading(&self, window: WindowId) -> bool {
        self.windows.get(&window).is_some_and(|entry| entry.closing.is_some())
    }

    /// Moves a window's frame rectangle.
    pub fn place_window(&mut self, window: WindowId, geometry: Rect) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if entry.geometry == geometry {
            return;
        }
        entry.geometry = geometry;
        self.sync(window, false);
    }

    /// Sets the window geometry the client committed (`xdg_surface.set_window_geometry`), in its surface's
    /// coordinates, or `None` while it set none and the whole surface is the window. The window's node takes the
    /// geometry's size, and the surface is drawn at the node's origin less the geometry's origin.
    pub fn set_window_client_geometry(&mut self, window: WindowId, geometry: Option<Rect>) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let geometry = geometry.filter(|geometry| !geometry.is_empty());
        let offset = geometry.map_or((0, 0), |geometry| (geometry.x, geometry.y));
        let size = geometry.map(Rect::size);
        if entry.surface_offset == offset && entry.geometry_size == size {
            return;
        }
        if let Some(size) = size {
            self.keep_for_dissolve(window, size);
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.surface_offset = offset;
        entry.geometry_size = size;
        self.sync(window, false);
    }

    /// The window's client drew the size it was last asked for, or the one it chose (a terminal draws whole character cells): the
    /// node takes the client's window geometry again, whatever size the plugin wrote, and publishes it. Until then a size the plugin
    /// wrote stands over a commit that leaves the geometry as it was, so the client's lag behind a configure does not undo it.
    pub fn follow_client_size(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        let (Some(node), Some(content)) = (entry.node, entry.content) else {
            return;
        };
        // A timed write of the size still plays: the window shows its presented rectangle until it ends.
        if self.size_track_running(node) {
            return;
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let presented = std::mem::take(&mut entry.presenting);
        let size = Self::frame_size(entry, content);
        // What the tree holds, which a plugin's write changes without the composer publishing it.
        let held = |key: &str| match self.scene.value(node, key) {
            Some(TreeValue::Double(value)) => Some(*value),
            _ => None,
        };
        if self.scene.bounds(node).map(Rect::size) == Some(size)
            && held(member::node::WIDTH) == Some(f64::from(size.width))
            && held(member::node::HEIGHT) == Some(f64::from(size.height))
        {
            if presented {
                self.apply_extents(window);
            }
            return;
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.applied_size = None;
        // What was last published is not what the node holds: the plugin wrote over it.
        if let Some(published) = entry.published_geometry.as_mut() {
            published[2] = f64::NAN;
            published[3] = f64::NAN;
        }
        self.sync(window, false);
    }

    /// Shows or hides a window without forgetting where it is.
    ///
    /// Hiding fades the window's last picture out, as an unmap does, so a minimise is seen rather
    /// than cut. Showing it again while that fade runs eases it back to opaque on the same node.
    /// The window's content is kept either way, so the next show draws what the client last
    /// committed.
    pub fn set_window_visible(&mut self, window: WindowId, visible: bool) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if entry.visible == visible {
            return;
        }
        if visible {
            entry.visible = true;
            if !self.cancel_hide_fade(window) {
                self.sync(window, false);
            }
            return;
        }
        let closing = if self.is_fading(window) {
            None
        } else {
            self.snapshot(window, CloseEnd::Hide)
        };
        self.hide_with_snapshot(window, closing);
    }

    /// The body of [`Composer::set_window_visible`] when hiding: records the window as hidden,
    /// then fades its picture out if there is one, or drops its node at once.
    ///
    /// A window that is already fading for an unmap or a destroy keeps that fade, which ends in
    /// a node that stays gone while the window is hidden.
    fn hide_with_snapshot(&mut self, window: WindowId, closing: Option<Closing>) {
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.visible = false;
        }
        if self.is_fading(window) {
            return;
        }
        let node = self.windows.get(&window).and_then(|entry| entry.node);
        match (closing, node) {
            (Some(closing), Some(node)) => self.start_fade(window, node, closing),
            _ => self.sync(window, false),
        }
    }

    /// Applies the `secure` value the plugin wrote on each window's node to the window's mark, so a window the plugin
    /// marks is masked in a capture and one it clears is not. A window whose node holds no `secure` value keeps
    /// its mark. Called each frame after the tree's transactions apply.
    pub fn follow_plugin_secure(&mut self) {
        let written: Vec<(WindowId, bool)> = self
            .windows
            .iter()
            .filter_map(
                |(window, entry)| match self.scene.value(entry.node?, member::node::SECURE)? {
                    TreeValue::Bool(secure) => Some((*window, *secure)),
                    _ => None,
                },
            )
            .collect();
        for (window, secure) in written {
            self.set_window_secure(window, secure);
        }
    }

    /// Marks a window's surface secure, or clears the mark.
    ///
    /// A secure surface is masked in a capture, and the frame that a capture reads back
    /// is kept only when it has a secure layer. The mark changes what a capture shows
    /// without changing the pixels on screen, so the window is damaged with force: the
    /// frame is redrawn and the capture reads the new mark rather than a stale frame.
    pub fn set_window_secure(&mut self, window: WindowId, secure: bool) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if entry.secure == secure {
            return;
        }
        entry.secure = secure;
        self.sync(window, true);
    }

    /// Sets a window's group opacity.
    ///
    /// A value outside 0 to 1 or a non-finite one is clamped, because the animation
    /// player can overshoot and a `NaN` opacity would poison the blend.
    pub fn set_window_opacity(&mut self, window: WindowId, opacity: f32) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if entry.transform.opacity == opacity {
            return;
        }
        entry.transform.opacity = opacity;
        self.sync(window, true);
    }

    /// Sets a window's `wp_alpha_modifier_v1` factor, which multiplies its node's opacity.
    ///
    /// A factor outside zero to one, or not finite, is clamped the same way as the group
    /// opacity, so a bad value cannot poison the blend. A closing window keeps the factor its
    /// fade began with, as its placement does.
    pub fn set_window_surface_alpha(&mut self, window: WindowId, factor: f32) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let factor = if factor.is_finite() {
            factor.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if entry.surface_alpha == factor {
            return;
        }
        entry.surface_alpha = factor;
        self.sync(window, true);
    }

    /// Sets a window's opacity from a matched window rule. It folds into the node's opacity
    /// beside the placement opacity and the client's surface factor.
    ///
    /// Placement writes `transform.opacity` on every layout, so a rule keeps its own factor:
    /// writing the rule's value there would be overwritten by the next placement.
    pub fn set_window_rule_opacity(&mut self, window: WindowId, opacity: f32) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if entry.rule_opacity == opacity {
            return;
        }
        entry.rule_opacity = opacity;
        self.sync(window, true);
    }

    /// Sets the plugin's opacity for a window, which multiplies its group opacity. A value
    /// outside 0 to 1, or not finite, is refused and the window keeps its current opacity.
    pub fn set_plugin_opacity(&mut self, window: WindowId, opacity: f32) -> Result<(), PluginVisualError> {
        if !(0.0..=1.0).contains(&opacity) {
            return Err(PluginVisualError::OutOfRange);
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return Ok(());
        };
        if entry.plugin_opacity != opacity {
            entry.plugin_opacity = opacity;
            self.sync(window, true);
        }
        Ok(())
    }

    /// Sets the plugin's uniform scale for a window, about its centre. A value outside 0.01 to
    /// 10, or not finite, is refused and the window keeps its current scale.
    pub fn set_plugin_scale(&mut self, window: WindowId, scale: f32) -> Result<(), PluginVisualError> {
        if !(PLUGIN_SCALE_MIN..=PLUGIN_SCALE_MAX).contains(&scale) {
            return Err(PluginVisualError::OutOfRange);
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return Ok(());
        };
        if entry.plugin_scale != scale {
            entry.plugin_scale = scale;
            self.sync(window, true);
        }
        Ok(())
    }

    /// Sets the plugin's offset for a window, in logical pixels. A component outside plus or
    /// minus 100000, or not finite, refuses the whole offset and the window keeps its current one.
    pub fn set_plugin_offset(&mut self, window: WindowId, x: f64, y: f64) -> Result<(), PluginVisualError> {
        if !(x.abs() <= PLUGIN_OFFSET_LIMIT && y.abs() <= PLUGIN_OFFSET_LIMIT) {
            return Err(PluginVisualError::OutOfRange);
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return Ok(());
        };
        if entry.plugin_offset != (x, y) {
            entry.plugin_offset = (x, y);
            self.sync(window, true);
        }
        Ok(())
    }

    /// Puts a window's plugin visuals back to their defaults: fully opaque, unscaled, unoffset.
    pub fn reset_plugin_visuals(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let defaults = (1.0, 1.0, (0.0, 0.0));
        if (entry.plugin_opacity, entry.plugin_scale, entry.plugin_offset) == defaults {
            return;
        }
        entry.plugin_opacity = 1.0;
        entry.plugin_scale = 1.0;
        entry.plugin_offset = (0.0, 0.0);
        self.sync(window, true);
    }

    /// Sets a window's multiplicative tint.
    pub fn set_window_tint(&mut self, window: WindowId, tint: Color) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if !tint.is_finite() || entry.transform.tint == tint {
            return;
        }
        entry.transform.tint = tint;
        self.sync(window, true);
    }

    /// Sets a window's corner radius, in logical pixels.
    ///
    /// The radius is the scene's own property (`VisualTransform::corner_radius`), so a
    /// tween can animate it and the frame carries it to whichever renderer draws the
    /// window. A negative or non-finite radius is ignored rather than clamped: a corner
    /// the caller cannot express is a caller bug, and drawing a square window would
    /// hide it.
    pub fn set_window_corner_radius(&mut self, window: WindowId, radius: f32) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if !radius.is_finite() || radius < 0.0 || entry.transform.corner_radius == radius {
            return;
        }
        entry.transform.corner_radius = radius;
        self.sync(window, true);
    }

    /// Sets a window's rotation about the depth axis in radians, the 2D rotation.
    ///
    /// The window is drawn turned, through its matrix, and the damage model keeps the rotated bounds.
    pub fn set_window_rotation(&mut self, window: WindowId, radians: f64) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        if !radians.is_finite() || entry.transform.base.rotation.z == radians {
            return;
        }
        entry.transform.base.rotation.z = radians;
        self.sync(window, true);
    }

    /// Places a window's frame and base transform together: its rotation, scale and depth
    /// offset. A window already drawn tweens from where it is to the new placement; a new
    /// window takes it at once.
    ///
    /// The x and y offset always come from `geometry`, so the base transform's offset is
    /// only its depth.
    pub fn place_window_animated(&mut self, window: WindowId, geometry: Rect, base: gnoblin_types::Transform) {
        if !self.windows.contains_key(&window) {
            self.insert_window(window, geometry);
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.geometry = geometry;
        let mut base = base;
        if !is_drawable_scale(base.scale) {
            log::warn!(area = "render", %window, "a window's scale is refused: invalid-scale; keeping its previous scale");
            base.scale = entry.transform.base.scale;
        }
        entry.transform.base = base;
        self.sync_animated(window);
    }

    /// A window's node's world matrix, as the scene currently holds it, or `None` when it is not drawn.
    #[must_use]
    pub fn window_matrix(&self, window: WindowId) -> Option<Mat4> {
        let node = self.windows.get(&window)?.node?;
        self.scene.world_matrix(node)
    }

    /// A window's node's bounds projected to the output plane, including what the node draws past them (a client's
    /// shadow outside its window geometry), or `None` when it is not drawn.
    #[must_use]
    pub fn window_projected_bounds(&self, window: WindowId) -> Option<Rect> {
        let node = self.windows.get(&window)?.node?;
        self.scene.absolute_bounds(node)
    }

    /// The window geometry on the output plane, rounded to whole pixels: the rectangle of the window's node, where a
    /// plugin that holds the tree put the window. `None` when the window has no node yet or it is not drawn.
    #[must_use]
    pub fn window_frame(&self, window: WindowId) -> Option<Rect> {
        let node = self.windows.get(&window)?.node?;
        self.scene.content_bounds(node).map(gnoblin_types::RectF::to_pixel)
    }

    /// The window a ray at a point on the output plane lands on, and the point in that window's local space, which is
    /// relative to the window geometry's origin (the surface point is that point plus the geometry's origin in the
    /// surface). The topmost window wins, and a window `accept` refuses at its local point (one whose surfaces take no
    /// input there) passes the point through to what lies under it.
    ///
    /// A View of the `normal` band above the windows that forwards its input takes the ray into its source first (see
    /// [`Composer::plugin_node_at`]): the window is then the one the View's picture shows under the ray, wherever that
    /// window is drawn on the output, and a ray that lands on nothing in the picture lands on no window. A View the
    /// plugin put in another band is [`Composer::landing_at`]'s.
    #[must_use]
    pub fn window_at(&self, point: PointF, accept: &dyn Fn(WindowId, PointF) -> bool) -> Option<(WindowId, PointF)> {
        let landing = self.landing_where(
            point,
            &|node| {
                self.window_of(node).is_some()
                    || (self.forwards_input(node) && self.scene.drawn_band(node) == Band::Normal)
            },
            accept,
        )?;
        match landing {
            Landing::Window(window, local) => Some((window, local)),
            Landing::Node(..) | Landing::Nowhere => None,
        }
    }

    /// Where a ray at a point on the output plane lands among the nodes `admit` lets take it. A window that `takes_input`
    /// refuses at its local point (a client's shadow outside its input region) passes the ray through to what lies under
    /// it, as an input-unset node does, so a node of the plugin's or another window below is hit there. A View that lands
    /// the ray on such a window passes it through the same way.
    fn landing_where(
        &self,
        point: PointF,
        admit: &dyn Fn(NodeId) -> bool,
        takes_input: &dyn Fn(WindowId, PointF) -> bool,
    ) -> Option<Landing> {
        let mut passed = Vec::new();
        loop {
            let hit = self
                .scene
                .hit_test_where(point, &|node| !passed.contains(&node) && admit(node))?;
            match self.landing(hit.node, hit.local, VIEW_DEPTH) {
                Landing::Window(window, local) if !takes_input(window, local) => passed.push(hit.node),
                landing => return Some(landing),
            }
        }
    }

    /// The window whose node is `node`.
    fn window_of(&self, node: NodeId) -> Option<WindowId> {
        self.windows
            .iter()
            .find_map(|(window, entry)| (entry.node == Some(node)).then_some(*window))
    }

    /// Sets what a View's capture picture draws in place of a secure node. It is the same choice an output capture
    /// makes, and the compositor sets it once, from the `capture.secure-treatment` setting, before any frame.
    pub fn set_secure_treatment(&mut self, treatment: SecureTreatment) {
        if self.secure_treatment == treatment {
            return;
        }
        self.secure_treatment = treatment;
        // A picture drawn under the other treatment would keep the wrong pixels in a secure node's place.
        self.views.clear();
    }

    /// The scene node of a window, once the composer has given it one.
    #[must_use]
    pub fn window_node(&self, window: WindowId) -> Option<NodeId> {
        self.windows.get(&window).and_then(|entry| entry.node)
    }

    /// Whether `node` and every node above it are visible: false for a window node the plugin hid, or one under a hidden node (the
    /// windows of a workspace that is not shown). Opacity is not asked, so a window fading in from transparent is still drawn.
    fn shown_in_tree(&self, node: NodeId) -> bool {
        let mut current = Some(node);
        while let Some(at) = current {
            if self.scene.visible(at) == Some(false) {
                return false;
            }
            current = self.scene.parent(at);
        }
        true
    }

    /// Adds the compositor's seat node for the main wl_seat, a child of the root. The plugin
    /// cannot destroy or move it. Its name is text only, so it is not a second wl_seat global.
    pub fn add_main_seat(&mut self, name: &str) -> Option<NodeId> {
        if let Some(seat) = self.main_seat {
            return Some(seat);
        }
        let id = self.node_ids.allocate()?;
        let root = *self.scene.root_ids().first()?;
        let mut spec = NodeSpec::new(Rect::new(0, 0, 0, 0));
        spec.parent = Some(root);
        spec.input = false;
        self.create(id, spec, class::SEAT).ok()?;
        self.write(id, member::node::NAME, TreeValue::Text(name.to_owned()));
        self.write(id, member::seat::POINTER_X, TreeValue::Double(0.0));
        self.write(id, member::seat::POINTER_Y, TreeValue::Double(0.0));
        self.main_seat = Some(id);
        self.publish_seat_screen();
        self.publish_effect_kinds();
        self.publish_user_shaders();
        Some(id)
    }

    /// Publishes the screen under the main seat's pointer as the seat's `screen`. When the
    /// pointer is over no screen, or none has been declared yet, the first screen is
    /// published, or none. Only a change is published.
    fn publish_seat_screen(&mut self) {
        let Some(seat) = self.main_seat else {
            return;
        };
        let x = self.scene.number(seat, member::seat::POINTER_X).unwrap_or(0.0);
        let y = self.scene.number(seat, member::seat::POINTER_Y).unwrap_or(0.0);
        let contains = |node: &NodeId| {
            let (Some(nx), Some(ny), Some(w), Some(h)) = (
                self.scene.number(*node, member::node::X),
                self.scene.number(*node, member::node::Y),
                self.scene.number(*node, member::node::WIDTH),
                self.scene.number(*node, member::node::HEIGHT),
            ) else {
                return false;
            };
            x >= nx && x < nx + w && y >= ny && y < ny + h
        };
        let target = self
            .screens
            .values()
            .copied()
            .find(contains)
            .or_else(|| self.screens.values().next().copied());
        self.write(seat, member::seat::SCREEN, TreeValue::Node(target));
    }

    /// Publishes the pointer's layout position on the main seat. Only a change is published.
    pub fn set_main_seat_pointer(&mut self, x: f64, y: f64) {
        let Some(seat) = self.main_seat else {
            return;
        };
        for (key, value) in [(member::seat::POINTER_X, x), (member::seat::POINTER_Y, y)] {
            self.write(seat, key, TreeValue::Double(value));
        }
        self.publish_seat_screen();
    }

    /// Publishes the reduced-motion setting on the main seat, only when its value changes.
    pub fn publish_main_seat_motion(&mut self) {
        let Some(seat) = self.main_seat else {
            return;
        };
        let reduced_motion = self.reduced_motion;
        self.write(seat, member::seat::REDUCED_MOTION, TreeValue::Bool(reduced_motion));
    }

    /// Publishes the input devices the main seat has, one `id:name:caps` item each in the order they
    /// arrived, on its read-only `device` property. Only a change is published, so a repeated call with the
    /// same list sends the plugin nothing.
    pub fn publish_main_seat_devices(&mut self, devices: Vec<String>) {
        let Some(seat) = self.main_seat else {
            return;
        };
        self.write(seat, member::seat::DEVICE, TreeValue::ListText(devices));
    }

    /// Publishes the keyboard layouts the main seat switches between, one `kind:id` item each, on its read-only
    /// `input_sources` property, and the index of the one in use on `active_input_source`. Only a change is published.
    pub fn publish_main_seat_input_sources(&mut self, sources: Vec<String>, active: usize) {
        let Some(seat) = self.main_seat else {
            return;
        };
        let active = i64::try_from(active).unwrap_or(i64::MAX);
        self.write(seat, member::seat::INPUT_SOURCES, TreeValue::ListText(sources));
        self.write(seat, member::seat::ACTIVE_INPUT_SOURCE, TreeValue::Int(active));
    }

    /// Publishes the window that holds keyboard focus on the main seat, or none. Only a change
    /// is published. What is published is remembered, so a plugin write can be told apart.
    pub fn set_main_seat_focus(&mut self, window: Option<WindowId>) {
        let Some(seat) = self.main_seat else {
            return;
        };
        let target = window.and_then(|window| self.window_node(window));
        if target.is_none() && self.plugin_focus.is_some() && self.main_seat_focus() == self.plugin_focus {
            // The plugin holds the seat focus on one of its nodes; "no window" does not take it back.
            return;
        }
        self.plugin_focus = None;
        self.published_focus = target;
        self.write(seat, member::seat::FOCUS, TreeValue::Node(target));
    }

    /// Records that the plugin wrote the main seat's `focus` onto one of its own nodes, so the
    /// compositor's "no window" publishes do not take the focus back. The write is not republished.
    pub fn hold_seat_focus_for_plugin(&mut self) {
        self.plugin_focus = self.main_seat_focus();
        self.published_focus = None;
    }

    /// Gives the main seat's focus back to the compositor: a window or no window replaces the
    /// plugin's node on the next publish.
    pub fn release_plugin_focus(&mut self) {
        self.plugin_focus = None;
    }

    /// Whether the plugin holds the main seat's focus on one of its nodes.
    #[must_use]
    pub fn plugin_holds_seat_focus(&self) -> bool {
        self.plugin_focus.is_some()
    }

    /// Whether the node the plugin held the main seat's focus on no longer exists.
    #[must_use]
    pub fn plugin_focus_node_gone(&self) -> bool {
        self.plugin_focus.is_some_and(|node| self.scene.node(node).is_none())
    }

    /// The plugin's node that holds the main seat's focus and takes input, the target of the keys
    /// the router does not consume. A node that was destroyed or stopped taking input is not one.
    #[must_use]
    pub fn plugin_key_target(&self) -> Option<NodeId> {
        let node = self.plugin_focus?;
        (self.main_seat_focus() == Some(node) && self.scene.input(node) == Some(true)).then_some(node)
    }

    /// Whether the plugin host has declared that it draws decorations: the main seat's
    /// `decorations_available` is true and the plugin host holds the tree. With no plugin, or one that has not declared it, a
    /// client is never told the compositor draws its frame.
    #[must_use]
    pub fn decorations_available(&self) -> bool {
        self.scene.holder_attached() && self.decorations_declared()
    }

    /// Whether the main seat's `decorations_available` is true, whoever holds the tree.
    #[must_use]
    pub fn decorations_declared(&self) -> bool {
        self.main_seat.is_some_and(|seat| {
            matches!(
                self.scene.value(seat, member::seat::DECORATIONS_AVAILABLE),
                Some(TreeValue::Bool(true))
            )
        })
    }

    /// The id of the workspace the plugin host declared active, from the main seat's `active_workspace`.
    /// `None` while no plugin host holds the tree or it has written none, so a stale answer never outlives its writer.
    #[must_use]
    pub fn active_workspace(&self) -> Option<String> {
        if !self.scene.holder_attached() {
            return None;
        }
        let seat = self.main_seat?;
        match self.scene.value(seat, member::seat::ACTIVE_WORKSPACE) {
            Some(TreeValue::Text(id)) if !id.is_empty() => Some(id.clone()),
            _ => None,
        }
    }

    /// The workspaces the desktop that holds the tree has, one `id:name` item each, from the main seat's `desktop_workspaces`.
    /// Empty while nothing holds the tree or the holder has written none, so a stale list never outlives its writer.
    #[must_use]
    pub fn desktop_workspaces(&self) -> Vec<String> {
        self.desktop_list(member::seat::DESKTOP_WORKSPACES)
    }

    /// Which workspace each output shows, one `connector:id` item per output that shows one of its own, from the main seat's
    /// `shown_workspaces`. Empty while nothing holds the tree or the holder has written none, like [`Self::desktop_workspaces`].
    #[must_use]
    pub fn shown_workspaces(&self) -> Vec<String> {
        self.desktop_list(member::seat::SHOWN_WORKSPACES)
    }

    /// A list of text the desktop writes on the main seat, read only while the desktop holds the tree.
    fn desktop_list(&self, key: &str) -> Vec<String> {
        if !self.scene.holder_attached() {
            return Vec::new();
        }
        let Some(seat) = self.main_seat else {
            return Vec::new();
        };
        match self.scene.value(seat, key) {
            Some(TreeValue::ListText(items)) => items.clone(),
            _ => Vec::new(),
        }
    }

    /// Clears the main seat's `decorations_available`: the plugin host that wrote it no longer holds the tree, so nothing
    /// draws decorations. Published like any other change, so the next plugin starts from a seat nobody declared on.
    pub fn release_decorations_declared(&mut self) {
        let Some(seat) = self.main_seat else {
            return;
        };
        self.write(seat, member::seat::DECORATIONS_AVAILABLE, TreeValue::Bool(false));
    }

    /// Whether the plugin host turned the compositor's own window animations off: the main seat's
    /// `builtin_motion` is false and the plugin host holds the tree. With no plugin holding the tree the seat's value is ignored and
    /// this is false; the animations then run for the lengths of the [`MotionPolicy`], which are zero (instant) until a
    /// setting gives them lengths (`motion.*`, which the `window-fades` plugin sets).
    #[must_use]
    pub fn builtin_motion_off(&self) -> bool {
        self.scene.holder_attached()
            && self.main_seat.is_some_and(|seat| {
                matches!(
                    self.scene.value(seat, member::seat::BUILTIN_MOTION),
                    Some(TreeValue::Bool(false))
                )
            })
    }

    /// Whether a window's fade in, fade out and placement tween play: motion is not reduced and the plugin did not
    /// turn the compositor's own animations off. The plugin's own timed writes do not ask this; they play unless
    /// motion is reduced.
    fn builtin_motion_plays(&self) -> bool {
        !self.reduced_motion && !self.builtin_motion_off()
    }

    /// Sets a compositor policy knob. A setting changes animations started after the call; one already running
    /// finishes with the length it began with.
    pub fn setting_set(&mut self, setting: Setting) {
        match setting {
            Setting::Motion(policy) => self.motion_policy = policy,
            Setting::Zoom(zoom) => self.zoom = zoom,
            Setting::ColourFilter(rows) => self.colour_filter = rows,
        }
    }

    /// The magnifier's factor now, or `None` for no magnifier.
    #[must_use]
    pub fn zoom(&self) -> Option<f32> {
        self.zoom
    }

    /// The colour transform rows now, or `None` for colours left unchanged.
    #[must_use]
    pub fn colour_filter(&self) -> Option<[[f32; 5]; 4]> {
        self.colour_filter
    }

    /// The length of the compositor's own window motion now.
    #[must_use]
    pub fn motion_policy(&self) -> MotionPolicy {
        self.motion_policy
    }

    /// How the plugin asked a window's client to be paced: its node's `frame_policy` and `frame_rate`. A window with no
    /// node, a policy nobody wrote, or any policy while no plugin host holds the tree is [`FramePolicy::Auto`]. A refused
    /// value never reaches the node, so the text is one of the three the schema names.
    #[must_use]
    pub fn window_frame_policy(&self, window: WindowId) -> FramePolicy {
        if !self.scene.holder_attached() {
            return FramePolicy::Auto;
        }
        let Some(node) = self.windows.get(&window).and_then(|entry| entry.node) else {
            return FramePolicy::Auto;
        };
        match self.scene.value(node, member::window::FRAME_POLICY) {
            Some(TreeValue::Text(policy)) if policy == "hold" => FramePolicy::Hold,
            Some(TreeValue::Text(policy)) if policy == "throttle" => {
                let rate = match self.scene.value(node, member::window::FRAME_RATE) {
                    Some(TreeValue::Double(rate)) if *rate > 0.0 => *rate,
                    _ => DEFAULT_FRAME_RATE,
                };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let interval_ms = (1000.0 / rate).round().max(1.0) as u32;
                FramePolicy::Throttle { interval_ms }
            }
            _ => FramePolicy::Auto,
        }
    }

    /// Writes `presented` on a window's node, the time (milliseconds on `CLOCK_MONOTONIC`) the frame that showed the
    /// window reached the screen, when the plugin set the node's `report_presented`. A window that is not reported, or
    /// whose last stamp is the same millisecond, changes nothing.
    pub fn stamp_presented(&mut self, window: WindowId, millis: u64) {
        let Some(node) = self.windows.get(&window).and_then(|entry| entry.node) else {
            return;
        };
        if !matches!(
            self.scene.value(node, member::window::REPORT_PRESENTED),
            Some(TreeValue::Bool(true))
        ) {
            return;
        }
        self.write(node, member::window::PRESENTED, TreeValue::Uint(millis));
    }

    /// Sets what a plugin wrote to control the compositor back to its default, once the plugin host no longer holds the tree:
    /// the seat's `builtin_motion` is true again and every window's `frame_policy` is `auto`, its `frame_rate` 30 and
    /// its `report_presented` false and its `resize_edges` empty. A window cannot stay held with nobody to release it, and
    /// the next plugin starts from the built-in behaviour. Each change is published like any other.
    fn release_plugin_controls(&mut self) {
        let mut writes: Vec<(NodeId, &'static str, TreeValue)> = Vec::new();
        if let Some(seat) = self.main_seat
            && self.scene.value(seat, member::seat::BUILTIN_MOTION) == Some(&TreeValue::Bool(false))
        {
            writes.push((seat, member::seat::BUILTIN_MOTION, TreeValue::Bool(true)));
        }
        for node in self.windows.values().filter_map(|entry| entry.node) {
            for (key, value) in [
                (member::window::FRAME_POLICY, TreeValue::Text("auto".to_owned())),
                (member::window::FRAME_RATE, TreeValue::Double(DEFAULT_FRAME_RATE)),
                (member::window::REPORT_PRESENTED, TreeValue::Bool(false)),
                // A resize the plugin was running ended with it: no edge is held for a resize nobody runs.
                (member::window::RESIZE_EDGES, TreeValue::ListText(Vec::new())),
            ] {
                if self.scene.value(node, key).is_some_and(|held| *held != value) {
                    writes.push((node, key, value));
                }
            }
        }
        for (node, key, value) in writes {
            self.write(node, key, value);
        }
        self.let_go_of_held_edges();
    }

    /// The node the main seat's `focus` names, which the plugin may have written.
    #[must_use]
    pub fn main_seat_focus(&self) -> Option<NodeId> {
        self.main_seat
            .and_then(|seat| self.scene.reference(seat, member::seat::FOCUS))
    }

    /// Whether the plugin wrote the main seat's `focus` since the compositor last published it.
    #[must_use]
    pub fn main_seat_focus_written_by_plugin(&self) -> bool {
        let focus = self.main_seat_focus();
        focus != self.published_focus && (self.plugin_focus.is_none() || focus != self.plugin_focus)
    }

    /// The window whose node the main seat's `focus` names.
    #[must_use]
    pub fn main_seat_focus_window(&self) -> Option<WindowId> {
        self.main_seat_focus().and_then(|node| self.window_of_node(node))
    }

    /// The managed window that is the scene node `node`, when one is.
    #[must_use]
    pub fn window_of_node(&self, node: NodeId) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, entry)| entry.node == Some(node))
            .map(|(window, _)| *window)
    }

    /// The plugin's node of the `normal` band a ray at a point on the output plane lands on, with the point in that
    /// node's local space: [`Composer::landing_at`] in `normal`, when it lands on a node. A window above it wins: only a
    /// topmost node that is not a window is the plugin's, so a plugin node under a window is not reported.
    ///
    /// A View is where `input_mode` decides. `capture` lands on the View itself, so it is the plugin's. `forward` (the
    /// default) takes the ray into the View's source, through the camera the picture was drawn with, and lands on what
    /// the picture shows there: a window is the client's and the plugin is sent nothing for the View, another node of
    /// the source is the plugin's, and a point where the picture shows nothing that takes input lands on nothing. A
    /// View that has no source has nothing to forward to and is the plugin's like any other node.
    #[must_use]
    pub fn plugin_node_at(
        &self,
        point: PointF,
        takes_input: &dyn Fn(WindowId, PointF) -> bool,
    ) -> Option<(NodeId, PointF)> {
        match self.landing_at(point, Band::Normal, takes_input)? {
            Landing::Node(node, local) => Some((node, local)),
            Landing::Window(..) | Landing::Nowhere => None,
        }
    }

    /// Where a ray at a point on the output plane lands among the nodes drawn in `band` ([`Scene::drawn_band`]), or
    /// `None` when no node of the band takes input there, so the ray goes on to what the frame draws under the band.
    /// The windows are in the `normal` band, so only there does a window take the ray, and it hides the plugin's nodes
    /// under it. A node the compositor created since the last frame and has not yet published in a batch is skipped
    /// (F29): the plugin has not heard of it, so it cannot be sent input, and the pick falls through to what lies under
    /// it. A View that forwards its input takes the ray into its source ([`Composer::plugin_node_at`]), so a View of any
    /// band may land the ray on a window. A window that `takes_input` refuses at its local point is not hit there
    /// ([`Composer::window_at`]): the ray lands on what is really under it, a plugin's node included.
    #[must_use]
    pub fn landing_at(
        &self,
        point: PointF,
        band: Band,
        takes_input: &dyn Fn(WindowId, PointF) -> bool,
    ) -> Option<Landing> {
        if band != Band::Normal && !self.scene.has_bands() {
            return None;
        }
        self.landing_where(
            point,
            &|node| {
                if self.window_of(node).is_some() {
                    return band == Band::Normal;
                }
                !self.unpublished(node) && self.scene.drawn_band(node) == band
            },
            takes_input,
        )
    }

    /// `point` of the output plane in the local space of the plugin node `node`, wherever it lies: what a press that
    /// holds the node is told of the pointer while the button stays down. `None` for a node that has gone.
    #[must_use]
    pub fn plugin_node_local(&self, node: NodeId, point: PointF) -> Option<PointF> {
        self.scene.local_point(node, point)
    }

    /// Whether a node the compositor created has not been published in a batch yet.
    fn unpublished(&self, node: NodeId) -> bool {
        self.tree_changes
            .iter()
            .any(|change| matches!(change, TreeChange::Created { node: created, .. } if *created == node))
    }

    /// Whether a holder is attached to the tree's placement, so window requests are the plugin's to decide.
    #[must_use]
    pub fn holder_attached(&self) -> bool {
        self.scene.holder_attached()
    }

    /// Replaces a window's content, or clears it.
    ///
    /// It damages the window's rectangle: nothing says which of its pixels changed. A client's commit goes through
    /// [`Composer::commit_window`], which damages only what the client drew. Content given to a window that is fading out
    /// after an unmap cancels the fade: the window eases back to opaque on the node it kept, rather than starting over
    /// with a new one. Content given to a window that lingers after an unmap lets the plugin's node go, and the window gets
    /// a new one (`linger.rs`). A window being destroyed is not revived.
    pub fn set_window_content(&mut self, window: WindowId, content: Option<Content>) {
        if content.is_some() && self.lingers_unmapped(window) {
            self.release_lingering(window);
        }
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        entry.content = content;
        if content.is_some() && self.cancel_hide_fade(window) {
            return;
        }
        self.sync(window, true);
        // The nodes that follow the window's size are placed for the size it shows now, not from the next frame.
        self.resolve_pins();
    }

    /// Whether `window` lingers after its client unmapped it, so it may still map again.
    fn lingers_unmapped(&self, window: WindowId) -> bool {
        self.lingering.contains_key(&window)
            && self
                .windows
                .get(&window)
                .and_then(|entry| entry.closing.as_ref())
                .is_some_and(|closing| closing.on_end == CloseEnd::Hide)
    }

    /// Stops a window's hide fade because the window is shown again, so its node takes the content
    /// it is given rather than fading out. Returns whether a fade was stopped.
    ///
    /// Only a visible window stops its fade: a window the workspace hid keeps fading out while
    /// its client commits or maps again, so it is not revived against the workspace's wish. A
    /// destroy fade is not stopped: the client cannot show a window it has destroyed. The fade's
    /// picture is dropped here, so the node is re-synced to the window's state.
    fn cancel_hide_fade(&mut self, window: WindowId) -> bool {
        let Some(entry) = self.windows.get(&window) else {
            return false;
        };
        let hide_fading = entry.visible
            && !self.lingering.contains_key(&window)
            && entry
                .closing
                .as_ref()
                .is_some_and(|closing| closing.on_end == CloseEnd::Hide);
        if !hide_fading {
            return false;
        }
        if let Some(entry) = self.windows.get_mut(&window) {
            entry.closing = None;
        }
        self.cancel_tracks(window);
        self.sync_with(window, true, true);
        true
    }

    /// Records a client's commit to a window: the content it committed, the buffer its pixels are read from (as
    /// [`SurfaceSource::of_buffer`] makes it with the encoding the surface committed) and Smithay's record of what the
    /// surface's commits damaged in that buffer, which becomes the rectangles of the key the window's layer carries
    /// ([`gnoblin_render_frame::frame::ContentKey`]).
    ///
    /// A commit that keeps the content as it was (the same crop, size and transform) damages what the client says it drew:
    /// the rectangles of the buffer its commits changed since the last one, where the window's node draws them, so a client
    /// that redraws a small part of a large window has the renderers redraw that part alone. A commit that changes the
    /// content, one whose damage is not known (a first commit, a new buffer with no damage recorded, damage Smithay no
    /// longer holds) and one to a window drawn through a pass that reads around its pixels ([`Scene::damage_part`]) damage
    /// the window's whole rectangle, as [`Composer::set_window_content`] does. A commit of the same buffer with no new
    /// damage recorded damages nothing, unless it asks for a frame callback (`wants_frame`): a frame is what answers that
    /// callback, so such a commit damages the window's whole rectangle. A client that paces itself by the callback alone
    /// (a fifo barrier, a commit that damages without attaching, a vsync source) would otherwise wait for a frame a still
    /// screen never draws.
    pub fn commit_window(
        &mut self,
        window: WindowId,
        content: Content,
        source: SurfaceSource,
        damage: &BufferDamage,
        wants_frame: bool,
    ) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let settled = entry.content == Some(content) && entry.visible && entry.closing.is_none();
        let new_frame = Self::frame_size(entry, content);
        let Some(node) = entry.node.filter(|_| settled) else {
            self.keep_for_dissolve(window, new_frame);
            self.set_window_content(window, Some(content));
            self.set_window_pixels(window, Some(source), Some(damage));
            return;
        };
        let changed = entry.track.observe(&source, Some(damage), true);
        entry.buffer = Some(source);
        let at = (-entry.surface_offset.0, -entry.surface_offset.1);
        let parts = entry.track.damage().and_then(|rects| buffer_parts(&content, rects, at));
        // A View that draws this window re-reads its pixels from the buffer.
        let _ = self.scene.mark_dirty(node);
        let whole = match parts.filter(|_| changed) {
            Some(parts) if parts.iter().any(|part| part.width > 0.0 && part.height > 0.0) => {
                !self.scene.damage_part(node, &parts)
            }
            // The commit changed no pixel the window shows.
            Some(_) => wants_frame,
            // What changed is not known, or nothing did.
            None => changed || wants_frame,
        };
        self.sync(window, whole);
    }

    /// [`Composer::commit_window`]'s pixels for pixels that are not a client's live buffer, or whose damage is not known:
    /// what the layer's key says changed is the whole picture. The scene does not look inside them, so they carry no damage
    /// of their own: the change that showed them went through [`Composer::set_window_content`].
    pub fn set_window_source(&mut self, window: WindowId, source: Option<SurfaceSource>) {
        self.set_window_pixels(window, source, None);
    }

    /// Records where a window's pixels come from and what changed in them, for the layer's key.
    fn set_window_pixels(&mut self, window: WindowId, source: Option<SurfaceSource>, damage: Option<&BufferDamage>) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let node = entry.node;
        if let Some(source) = &source {
            entry.track.observe(source, damage, true);
        }
        entry.buffer = source;
        // A View that draws this window re-reads its pixels from the new buffer.
        if let Some(node) = node {
            let _ = self.scene.mark_dirty(node);
        }
    }

    /// Replaces the surfaces of a window's tree below its toplevel surface: its subsurfaces and its popups.
    ///
    /// Each surface is a node of its own under its parent's node, so it moves, fades and is captured with the
    /// window, and it is damaged exactly where it is drawn: a surface that is new, moved, resized or reordered
    /// damages its rectangle, one that is no longer in the list damages the rectangle it held, and one that
    /// committed since the last list ([`TreeSurface::damaged`]) damages its rectangle though nothing else changed.
    /// The window's own node keeps the toplevel surface alone. Nodes are made when the window has a node, so a list
    /// given to a window that is not drawn is kept and built when it is; a window that is closing keeps the tree it
    /// had until it is gone.
    pub fn set_window_surfaces(&mut self, window: WindowId, surfaces: Vec<TreeSurface>) {
        self.set_surfaces(TreeOwner::Window(window), surfaces);
    }

    /// [`Composer::set_window_surfaces`] for a layer surface: its subsurfaces and its popups. They are nodes under the
    /// layer surface's own node, so they are placed against it, move with it and are drawn, damaged and picked with it.
    /// A layer surface that has no content has none: the list is kept and built when it has.
    pub fn set_layer_surfaces(&mut self, node: NodeId, surfaces: Vec<TreeSurface>) {
        self.set_surfaces(TreeOwner::Layer(node), surfaces);
    }

    /// Replaces an owner's surface list and builds the nodes it names.
    fn set_surfaces(&mut self, owner: TreeOwner, surfaces: Vec<TreeSurface>) {
        let Some(tree) = self.tree_mut(owner) else {
            return;
        };
        tree.list = surfaces;
        self.sync_tree(owner);
        if let TreeOwner::Window(window) = owner {
            self.apply_extents(window);
        }
    }

    /// The surfaces and nodes of an owner's tree, or `None` when the owner is gone.
    fn tree_ref(&self, owner: TreeOwner) -> Option<&SurfaceTree> {
        match owner {
            TreeOwner::Window(window) => self.windows.get(&window).map(|entry| &entry.tree),
            TreeOwner::Layer(node) => self.layer_nodes.get(&node).map(|layer| &layer.tree),
        }
    }

    /// [`Composer::tree_ref`] to change.
    fn tree_mut(&mut self, owner: TreeOwner) -> Option<&mut SurfaceTree> {
        match owner {
            TreeOwner::Window(window) => self.windows.get_mut(&window).map(|entry| &mut entry.tree),
            TreeOwner::Layer(node) => self.layer_nodes.get_mut(&node).map(|layer| &mut layer.tree),
        }
    }

    /// The scene node an owner's surfaces hang from, and where the owner's root surface starts in that node's plane. A
    /// window's node is its window geometry, which starts at the geometry's offset inside its surface; a layer surface's
    /// node starts where its surface does. `None` when the owner is gone or is not drawn: a window with no node keeps its
    /// list to be built when it has one, and a window that is closing keeps the tree it had until it is gone.
    fn tree_root(&self, owner: TreeOwner) -> Option<(NodeId, (i32, i32))> {
        match owner {
            TreeOwner::Window(window) => {
                let entry = self.windows.get(&window)?;
                if entry.closing.is_some() {
                    return None;
                }
                Some((entry.node?, entry.surface_offset))
            }
            TreeOwner::Layer(node) => self.layer_nodes.contains_key(&node).then_some((node, (0, 0))),
        }
    }

    /// Makes the scene nodes under an owner's root node match its tree: nodes for new surfaces, none for gone ones,
    /// each node's place, size and order, and the tree's view of all of it.
    fn sync_tree(&mut self, owner: TreeOwner) {
        let Some((root, origin)) = self.tree_root(owner) else {
            return;
        };
        let Some(tree) = self.tree_mut(owner) else {
            return;
        };
        if tree.list.is_empty() && tree.nodes.is_empty() {
            return;
        }
        // A surface hung straight from the root surface is placed in the root node's plane, which for a window starts at
        // the window geometry's origin inside that surface.
        let mut list = std::mem::take(&mut tree.list);
        let mut nodes = std::mem::take(&mut tree.nodes);
        // A surface counts once, and only under a parent that came before it.
        let mut seen = BTreeSet::new();
        list.retain(|surface| surface.parent.is_none_or(|parent| seen.contains(&parent)) && seen.insert(surface.key));
        self.remove_stale_tree_nodes(&list, &mut nodes);
        // Where each surface is drawn: the protocol's place, or the plugin's for a subsurface it placed.
        let mut placed: BTreeMap<u64, (i32, i32)> = BTreeMap::new();
        for surface in &list {
            let parent = match surface.parent {
                None => root,
                Some(parent) => match nodes.get(&parent) {
                    Some(parent) => parent.node,
                    None => continue,
                },
            };
            let bounds = Rect::from_size(surface.content.size);
            let protocol_at = Self::tree_origin(surface, origin);
            if let Some(existing) = nodes.get_mut(&surface.key) {
                let at = self.settled_position(existing, surface, protocol_at);
                placed.insert(surface.key, at);
                let transform = Self::tree_transform(surface, at);
                self.update_tree_node(existing.node, bounds, transform, surface);
                existing
                    .track
                    .observe(&surface.source, surface.buffer_damage.as_ref(), surface.damaged);
            } else {
                let transform = Self::tree_transform(surface, protocol_at);
                if let Some(node) = self.create_tree_node(parent, bounds, transform, surface) {
                    placed.insert(surface.key, protocol_at);
                    let mut track = ContentTrack::new();
                    track.observe(&surface.source, surface.buffer_damage.as_ref(), true);
                    nodes.insert(
                        surface.key,
                        TreeNode {
                            node,
                            parent: surface.parent,
                            role: surface.role,
                            published: [f64::NAN; 4],
                            seen: surface_plugin::PluginSeen::default(),
                            track,
                        },
                    );
                }
            }
        }
        self.order_tree_nodes(root, &list, &nodes);
        for surface in &list {
            if let Some(node) = nodes.get_mut(&surface.key)
                && let Some(at) = placed.get(&surface.key)
            {
                self.publish_tree_geometry(node, surface, *at);
            }
        }
        for surface in &mut list {
            surface.damaged = false;
        }
        let Some(tree) = self.tree_mut(owner) else {
            return;
        };
        tree.keys = nodes.iter().map(|(key, node)| (node.node, *key)).collect();
        tree.nodes = nodes;
        tree.list = list;
    }

    /// Removes the nodes of surfaces that are gone from `tree`, or that now have another parent or role, along with
    /// everything under them: a surface still wanted under a removed node is made again by the caller.
    fn remove_stale_tree_nodes(&mut self, tree: &[TreeSurface], nodes: &mut BTreeMap<u64, TreeNode>) {
        let wanted: BTreeMap<u64, &TreeSurface> = tree.iter().map(|surface| (surface.key, surface)).collect();
        let mut stale: BTreeSet<u64> = nodes
            .iter()
            .filter(|(key, node)| {
                wanted
                    .get(key)
                    .is_none_or(|surface| surface.parent != node.parent || surface.role != node.role)
            })
            .map(|(key, _)| *key)
            .collect();
        loop {
            let below: Vec<u64> = nodes
                .iter()
                .filter(|(key, node)| !stale.contains(key) && node.parent.is_some_and(|parent| stale.contains(&parent)))
                .map(|(key, _)| *key)
                .collect();
            if below.is_empty() {
                break;
            }
            stale.extend(below);
        }
        let tops: Vec<NodeId> = stale
            .iter()
            .filter_map(|key| nodes.get(key))
            .filter(|node| node.parent.is_none_or(|parent| !stale.contains(&parent)))
            .map(|node| node.node)
            .collect();
        for node in tops {
            self.drop_node(node);
        }
        nodes.retain(|key, _| !stale.contains(key));
    }

    /// Where a surface's node sits in its parent's plane. A surface hung from the window's own surface is in the
    /// surface's coordinates, and its parent is the window's node, whose plane starts at the window geometry's origin
    /// `root` inside that surface. A surface hung from another surface is placed in that surface's plane as it is.
    fn tree_origin(surface: &TreeSurface, root: (i32, i32)) -> (i32, i32) {
        match surface.parent {
            None => (surface.offset.x - root.0, surface.offset.y - root.1),
            Some(_) => (surface.offset.x, surface.offset.y),
        }
    }

    /// The transform a surface's node holds: its place in its parent's plane, `at`, and its alpha factor.
    fn tree_transform(surface: &TreeSurface, at: (i32, i32)) -> VisualTransform {
        let mut transform = VisualTransform::IDENTITY;
        transform.base.offset = Vec3::new(f64::from(at.0), f64::from(at.1), 0.0);
        transform.opacity = if surface.alpha.is_finite() {
            surface.alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        transform
    }

    /// Makes the node of a surface that has none, under `parent`, and announces it to the tree as a `surface`.
    fn create_tree_node(
        &mut self,
        parent: NodeId,
        bounds: Rect,
        transform: VisualTransform,
        surface: &TreeSurface,
    ) -> Option<NodeId> {
        let Some(id) = self.node_ids.allocate() else {
            log::warn!(
                area = "render",
                "no compositor node id is left; a surface of a window is not drawn"
            );
            return None;
        };
        let mut spec = NodeSpec::new(bounds);
        spec.parent = Some(parent);
        spec.transform = transform;
        // The pointer reaches a popup or a subsurface through the protocol engine's own surface lookup, which is
        // what knows input regions, so the scene's pick passes through these nodes.
        spec.input = false;
        if let Err(error) = self.create(id, spec, class::SURFACE) {
            log::warn!(
                area = "render",
                ?error,
                "the node of a surface of a window is refused; it is not drawn"
            );
            return None;
        }
        let _ = self.scene.set_behind(id, surface.behind);
        self.write(
            id,
            member::surface::ROLE,
            TreeValue::Text(surface.role.name().to_owned()),
        );
        self.write(id, member::surface::MAPPED, TreeValue::Bool(true));
        Some(id)
    }

    /// Where a surface's node is drawn in its parent's plane. A subsurface the plugin placed (`placement_override`) is where
    /// the plugin wrote, in whole pixels: its client is not told, so the protocol's place stays the client's. Any other surface
    /// is at the protocol's place, and a place the plugin wrote on it that the compositor does not honour (a popup is placed
    /// through its configure, and a surface the plugin did not place is not the plugin's to move) is published back, so the
    /// plugin reads where the surface is and not where it asked for it.
    fn settled_position(&self, node: &mut TreeNode, surface: &TreeSurface, protocol_at: (i32, i32)) -> (i32, i32) {
        let current = self
            .scene
            .transform(node.node)
            .map(|transform| (transform.base.offset.x, transform.base.offset.y));
        if surface.role == TreeSurfaceRole::Subsurface
            && self.surface_placed(node.node)
            && let Some((x, y)) = current
        {
            return (x.round() as i32, y.round() as i32);
        }
        if let Some((x, y)) = current
            && [x, y] != [node.published[0], node.published[1]]
        {
            node.published[0] = f64::NAN;
            node.published[1] = f64::NAN;
        }
        protocol_at
    }

    /// Brings a surface's node to its size, place and paint side, and damages it when the surface committed.
    fn update_tree_node(&mut self, node: NodeId, bounds: Rect, transform: VisualTransform, surface: &TreeSurface) {
        if self.scene.bounds(node) != Some(bounds) {
            let _ = self.scene.set_bounds(node, bounds);
        }
        // A write of the transform it already holds still damages the node, which is what a commit means: the
        // buffer's handle is the same and its pixels are not.
        if surface.damaged || self.scene.transform(node) != Some(&transform) {
            let _ = self.scene.set_transform(node, transform);
        }
        let (behind, _) = self.surface_side(node, surface.behind);
        let _ = self.scene.set_behind(node, behind);
    }

    /// Puts the children of the window's node, and of each surface's node, in paint order: the surfaces behind their
    /// parent first, then whatever else is there (the plugin's own nodes keep their order among themselves), then
    /// the surfaces above, each group in the order the tree gave.
    fn order_tree_nodes(&mut self, window_node: NodeId, tree: &[TreeSurface], nodes: &BTreeMap<u64, TreeNode>) {
        let parents =
            std::iter::once((window_node, None)).chain(nodes.iter().map(|(key, node)| (node.node, Some(*key))));
        for (parent, key) in parents.collect::<Vec<_>>() {
            // Each surface with the side it paints on and the `stack` the plugin gave it: the plugin's order wins over the
            // protocol's, and surfaces with the same number keep the order the tree gave.
            let mut mine: Vec<(NodeId, bool, i64)> = tree
                .iter()
                .filter(|surface| surface.parent == key)
                .filter_map(|surface| {
                    let node = nodes.get(&surface.key)?.node;
                    let (behind, stack) = self.surface_side(node, surface.behind);
                    Some((node, behind, stack))
                })
                .collect();
            if mine.is_empty() {
                continue;
            }
            mine.sort_by_key(|(_, _, stack)| *stack);
            let current = self.scene.children(parent).unwrap_or(&[]).to_vec();
            let owned: BTreeSet<NodeId> = mine.iter().map(|(node, _, _)| *node).collect();
            let mut order: Vec<NodeId> = mine
                .iter()
                .filter(|(_, behind, _)| *behind)
                .map(|(node, _, _)| *node)
                .collect();
            order.extend(current.iter().filter(|node| !owned.contains(node)));
            order.extend(mine.iter().filter(|(_, behind, _)| !*behind).map(|(node, _, _)| *node));
            if order != current {
                let _ = self.scene.set_order(Some(parent), &order);
            }
        }
    }

    /// Publishes a surface's position and size to the tree when they changed since the last publish.
    fn publish_tree_geometry(&mut self, node: &mut TreeNode, surface: &TreeSurface, at: (i32, i32)) {
        let values = [
            f64::from(at.0),
            f64::from(at.1),
            f64::from(surface.content.size.width),
            f64::from(surface.content.size.height),
        ];
        self.write_rect(node.node, &mut node.published, values, 0);
    }

    /// Removes the nodes of a window's tree and forgets the tree, leaving the window's own node.
    fn drop_tree_nodes(&mut self, window: WindowId) {
        let Some(entry) = self.windows.get_mut(&window) else {
            return;
        };
        let nodes = std::mem::take(&mut entry.tree.nodes);
        entry.tree.keys.clear();
        entry.tree.list.clear();
        let tops: Vec<NodeId> = nodes
            .values()
            .filter(|node| node.parent.is_none_or(|parent| !nodes.contains_key(&parent)))
            .map(|node| node.node)
            .collect();
        for node in tops {
            self.drop_node(node);
        }
    }

    /// Sets the paint order, topmost first.
    pub fn set_stacking(&mut self, order: &[WindowId]) {
        let mut kept: Vec<WindowId> = Vec::with_capacity(self.order.len());
        // Each window is kept once; a repeat later in the reversed order is dropped.
        let mut seen: BTreeSet<WindowId> = BTreeSet::new();
        for window in order.iter().rev() {
            if self.windows.contains_key(window) && seen.insert(*window) {
                kept.push(*window);
            }
        }
        // Windows the policy did not name keep their place, above the ones it did, so
        // a half-applied order cannot make a window disappear.
        for window in &self.order {
            if seen.insert(*window) {
                kept.push(*window);
            }
        }
        if kept == self.order {
            return;
        }
        self.order = kept;
        // The scene's sibling order is the paint order. Only windows with a node are
        // siblings in the scene, so the order is applied to those, bottom first.
        // The compositor's own roots (the plugin's root) keep the bottom, below every window.
        let window_nodes: Vec<NodeId> = self
            .order
            .iter()
            .filter_map(|window| self.windows.get(window)?.node)
            .collect();
        let mut nodes: Vec<NodeId> = self
            .scene
            .root_ids()
            .iter()
            .copied()
            .filter(|id| !window_nodes.contains(id))
            .collect();
        nodes.extend(window_nodes);
        let _ = self.scene.set_order(None, &nodes);
        let windows: Vec<WindowId> = self.order.clone();
        for window in windows {
            self.sync(window, false);
        }
    }

    /// Every window, topmost first.
    ///
    /// It is [`Composer::paint_order`] from the top: what the frame draws last is what a ray meets first.
    #[must_use]
    pub fn window_stack(&self) -> Vec<WindowId> {
        let mut stack = self.paint_order().into_owned();
        stack.reverse();
        stack
    }

    /// Every window, bottom first: the one order the frame draws the windows in, their canvases (a frame's titlebar and
    /// edges) take their turns between, and the scene's hit test reads.
    ///
    /// With no plugin the order is the one [`Composer::set_stacking`] keeps. While the plugin host holds the tree its windows
    /// sit under its own nodes, so the order is the scene's: a depth-first walk, children after their parent, each
    /// sibling after the one below it. A window that has no node yet is not drawn, and counts as the topmost.
    fn paint_order(&self) -> Cow<'_, [WindowId]> {
        if !self.scene.holder_attached() {
            return Cow::Borrowed(&self.order);
        }
        let by_node: BTreeMap<NodeId, WindowId> = self
            .windows
            .iter()
            .filter_map(|(window, entry)| Some((entry.node?, *window)))
            .collect();
        let mut bottom_first: Vec<WindowId> = Vec::with_capacity(self.windows.len());
        let mut pending: Vec<NodeId> = self.scene.root_ids().iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            bottom_first.extend(by_node.get(&node));
            if let Some(children) = self.scene.children(node) {
                pending.extend(children.iter().rev());
            }
        }
        let placed: BTreeSet<WindowId> = bottom_first.iter().copied().collect();
        bottom_first.extend(self.order.iter().filter(|window| !placed.contains(window)));
        Cow::Owned(bottom_first)
    }

    /// Draws one output's frame from the damage [`Composer::begin_frame`] took.
    ///
    /// Returns whether anything has to be drawn: `false` means the output did not
    /// change and its previous pixels still stand.
    pub fn compose(&self, output: OutputId, frame: &mut OutputFrame) -> bool {
        self.frame_asked(output);
        frame.clear();
        frame.set_background(self.background);
        let Some(rect) = self.scene.outputs().get(&output).copied() else {
            return false;
        };
        let Some(damage) = self.damage.as_ref().and_then(|damage| damage.for_output(output)) else {
            return false;
        };
        for damaged in &damage.rects {
            frame.push_damage(local(*damaged, rect));
        }
        if frame.is_empty() {
            return false;
        }
        let mut spatial = false;
        // A canvas draws in the scene's paint order against the windows: above its parent and what is under that,
        // below what the tree puts after it. Windows keep the stacking order; canvases wait their turn. So does a
        // window's border ring, which is drawn over the whole frame: after the window's own surfaces and after every
        // canvas of its subtree (its titlebar), and before the next window. The windows' popups are drawn later, in their
        // own place of the stacking ([`STACKING`]).
        let ringed: Vec<(WindowId, NodeId)> = if self.effect_kinds.contains(&"border") {
            self.order
                .iter()
                .filter_map(|window| {
                    let node = self.windows.get(window)?.node?;
                    // A hidden window has no ring, as it has no content.
                    if !self.shown_in_tree(node) {
                        return None;
                    }
                    self.scene.effects(node)?.has("border").then_some((*window, node))
                })
                .collect()
        } else {
            Vec::new()
        };
        let views = self.view_nodes();
        let ranks = if self.canvases.is_empty() && ringed.is_empty() && !self.scene.has_bands() {
            BTreeMap::new()
        } else {
            self.paint_ranks()
        };
        // A canvas or View the plugin put in another band than `normal` waits for that band's turn, after the layer
        // surfaces of the layer the band names.
        let bands = self.band_pictures(&views, &ranks);
        // The frame is drawn in the session's stacking order, bottom first: the order the pointer finds what is drawn in,
        // from the top.
        let stack = self.layer_stack();
        let mut drawn = Vec::new();
        let covered = self.panel_cover.contains(&output);
        for stratum in STACKING {
            if covered && stratum.is_covered_by_fullscreen() {
                continue;
            }
            match stratum {
                Stratum::Layer(layer) => self.push_layer_surfaces(&stack, layer, rect, frame, &mut spatial),
                Stratum::Band(band) => self.push_band(band, &bands, rect, frame, &mut spatial),
                Stratum::Windows => drawn = self.push_windows(&ringed, &ranks, &views, rect, frame, &mut spatial),
                Stratum::WindowPopups => self.push_window_popups(&drawn, rect, frame, &mut spatial),
                Stratum::LayerPopups => self.push_layer_popups(&stack, rect, frame, &mut spatial),
            }
        }
        // A shader source the watchdog has switched off is left out, so its node draws without it.
        self.drop_switched_shaders(frame);
        // A blurred layer reads pixels around its damage, which only the backdrop may fill: it is redrawn whole.
        frame.expand_damage_for_blur();
        !frame.is_empty()
    }

    /// Adds the windows to `frame` with what is drawn among them (`Stratum::Windows`): the plugin's canvases of the `normal`
    /// band, each window's border ring (`ringed`), and the Views of the `normal` band above them. `ranks` is the scene's paint
    /// order. Returns the windows it drew, bottom first, whose popups [`Composer::push_window_popups`] draws later.
    fn push_windows(
        &self,
        ringed: &[(WindowId, NodeId)],
        ranks: &BTreeMap<NodeId, u32>,
        views: &BTreeSet<NodeId>,
        rect: Rect,
        frame: &mut OutputFrame,
        spatial: &mut bool,
    ) -> Vec<WindowId> {
        // Keyed by twice the paint rank, so a ring (the odd key after the last rank of its subtree) sorts after the
        // canvases under it and before the next node.
        // The canvases `placement` puts under a window are painted before it, in their own paint order.
        let under = self.canvases_under_windows();
        let mut queue: Vec<(u64, QueuedLayer)> = self
            .canvases
            .iter()
            .filter(|(node, picture)| picture.image.is_some() && self.scene.drawn(**node))
            .filter(|(node, _)| self.scene.drawn_band(**node) == Band::Normal)
            .filter(|(node, _)| !under.values().any(|nodes| nodes.contains(node)))
            .filter_map(|(node, _)| Some((u64::from(*ranks.get(node)?) * 2, QueuedLayer::Canvas(*node))))
            .collect();
        for (window, node) in ringed {
            if let Some(rank) = ranks.get(node) {
                let last = u64::from(*rank) + self.descendants(*node);
                queue.push((last * 2 + 1, QueuedLayer::Ring(*window)));
            }
        }
        queue.sort_unstable_by_key(|(key, _)| *key);
        let mut waiting = queue.into_iter().peekable();
        // The windows are drawn in the order the scene's hit test reads (`paint_order`), so a window the plugin raised in the
        // tree is drawn over the others with its frame, and is the one the pointer reaches.
        let order = self.paint_order();
        let window_ranks: BTreeSet<u32> = order
            .iter()
            .filter_map(|window| ranks.get(&self.windows.get(window)?.node?).copied())
            .collect();
        let mut drawn = Vec::with_capacity(order.len());
        for window in order.iter() {
            let Some(entry) = self.windows.get(window) else {
                continue;
            };
            let Some(window_node) = entry.node else {
                continue;
            };
            let rank = ranks.get(&window_node).copied();
            if let Some(rank) = rank {
                while let Some((_, item)) = waiting.next_if(|(key, _)| *key < u64::from(rank) * 2) {
                    self.push_waiting(item, rect, frame, spatial);
                }
            }
            // A window whose node the plugin hid, or that hangs under a hidden node (the windows of a workspace that is not shown),
            // is not drawn: its content goes with the titlebar and the other canvases under it, which `drawn` already leaves out.
            if !self.shown_in_tree(window_node) {
                continue;
            }
            for canvas in under.get(&window_node).into_iter().flatten() {
                if self.canvases.get(canvas).is_some_and(|picture| picture.image.is_some())
                    && self.scene.drawn(*canvas)
                    && self.scene.drawn_band(*canvas) == Band::Normal
                {
                    self.push_canvas(*canvas, rect, frame, spatial);
                }
            }
            let Some(paint) = self.window_paint(*window, entry, window_node, rect) else {
                continue;
            };
            self.push_window(&paint, entry, frame, spatial);
            drawn.push(*window);
            // The canvases of the window's subtree (its titlebar) and its ring wait until here, over the window's surfaces. A
            // window that hangs in this one's subtree keeps its place in the paint order, so what waits after it is drawn after
            // it.
            if let Some(rank) = rank {
                let ring = (u64::from(rank) + self.descendants(window_node)) * 2 + 1;
                let next = window_ranks
                    .range(rank..)
                    .find(|next| **next > rank)
                    .map_or(u64::MAX, |next| u64::from(*next) * 2);
                while let Some((_, item)) = waiting.next_if(|(key, _)| *key <= ring && *key < next) {
                    self.push_waiting(item, rect, frame, spatial);
                }
            }
        }
        for (_, item) in waiting {
            self.push_waiting(item, rect, frame, spatial);
        }
        // A View draws its source's picture at its own rectangle, above the windows it is
        // painted over and below the `top` layer, unless the plugin put it in another band.
        //
        // On the GPU path the picture is a texture the renderer draws from the View's scene, so the frame carries the
        // scene and a layer that samples its texture. Every GPU View is named alive, shown here or not, so the
        // renderer keeps the texture of one that is off this output and gives back the texture of one that is gone.
        frame.set_live_views(
            self.views
                .iter()
                .filter(|(_, picture)| picture.scene.is_some())
                .map(|(view, _)| view.get())
                .collect(),
        );
        for view in views {
            if self.scene.drawn_band(*view) == Band::Normal {
                self.push_view(*view, rect, frame, spatial);
            }
        }
        drawn
    }

    /// Adds the popups of each of `windows` (bottom first, as [`Composer::push_windows`] drew them) to `frame`, each with
    /// what hangs from it (`Stratum::WindowPopups`). A popup the plugin put behind its window is drawn with the window instead.
    fn push_window_popups(&self, windows: &[WindowId], output: Rect, frame: &mut OutputFrame, spatial: &mut bool) {
        for window in windows {
            let Some(entry) = self.windows.get(window) else {
                continue;
            };
            let Some(node) = entry.node else {
                continue;
            };
            if let Some(paint) = self.window_paint(*window, entry, node, output) {
                self.push_popups(&paint, node, Some(false), frame, spatial);
            }
        }
    }

    /// The position of every node in the scene's paint order, bottom first: a depth-first walk that visits a node
    /// before its children and a sibling after the one below it.
    fn paint_ranks(&self) -> BTreeMap<NodeId, u32> {
        let mut ranks = BTreeMap::new();
        let mut pending: Vec<NodeId> = self.scene.root_ids().iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            let rank = u32::try_from(ranks.len()).unwrap_or(u32::MAX);
            ranks.insert(node, rank);
            pending.extend(self.scene.children(node).unwrap_or(&[]).iter().rev());
        }
        ranks
    }

    /// The canvases and `views` the plugin put in a band other than `normal`, by band, each bottom first in the tree's
    /// paint order (`ranks`): what [`Composer::compose`] draws just over the surfaces of the band's layer. Empty when no
    /// node names a band.
    fn band_pictures(
        &self,
        views: &BTreeSet<NodeId>,
        ranks: &BTreeMap<NodeId, u32>,
    ) -> BTreeMap<Band, Vec<(u32, NodeId)>> {
        let mut bands: BTreeMap<Band, Vec<(u32, NodeId)>> = BTreeMap::new();
        if !self.scene.has_bands() {
            return bands;
        }
        let canvases = self
            .canvases
            .iter()
            .filter(|(node, picture)| picture.image.is_some() && self.scene.drawn(**node))
            .map(|(node, _)| *node);
        for node in canvases.chain(views.iter().copied()) {
            let band = self.scene.drawn_band(node);
            if band == Band::Normal {
                continue;
            }
            if let Some(rank) = ranks.get(&node) {
                bands.entry(band).or_default().push((*rank, node));
            }
        }
        for pictures in bands.values_mut() {
            pictures.sort_unstable();
        }
        bands
    }

    /// Draws the canvases and Views of one band of [`Composer::band_pictures`], in paint order.
    fn push_band(
        &self,
        band: Band,
        bands: &BTreeMap<Band, Vec<(u32, NodeId)>>,
        output: Rect,
        frame: &mut OutputFrame,
        spatial: &mut bool,
    ) {
        for (_, node) in bands.get(&band).into_iter().flatten() {
            if self.canvases.contains_key(node) {
                self.push_canvas(*node, output, frame, spatial);
            } else {
                self.push_view(*node, output, frame, spatial);
            }
        }
    }

    /// Draws what waited for its place in the paint order: a canvas, or a window's border ring.
    fn push_waiting(&self, item: QueuedLayer, output: Rect, frame: &mut OutputFrame, spatial: &mut bool) {
        match item {
            QueuedLayer::Canvas(canvas) => self.push_canvas(canvas, output, frame, spatial),
            QueuedLayer::Ring(window) => self.push_ring(window, output, frame),
        }
    }

    /// The number of nodes under `node`, which is how many paint ranks its subtree takes after its own.
    fn descendants(&self, node: NodeId) -> u64 {
        let mut count = 0;
        let mut pending: Vec<NodeId> = self.scene.children(node).unwrap_or(&[]).to_vec();
        while let Some(next) = pending.pop() {
            count += 1;
            pending.extend(self.scene.children(next).unwrap_or(&[]));
        }
        count
    }

    /// The frame of a window node on `output`, in the output's own logical space: the rectangle its content covers,
    /// together with the decoration children that lie outside it (a titlebar above the content, an edge of the
    /// plugin's frame) and are part of the frame (`placement` `frame`), and the corner radius the node carries.
    /// Everything a window draws, its content, its decoration, its borders and, when it asks for the frame, its shadow,
    /// is rounded and outlined by this one shape.
    fn window_shape(&self, node: NodeId, output: Rect) -> Option<WindowShape> {
        let mut area = self.scene.content_bounds(node)?;
        for child in self.scene.children(node).unwrap_or(&[]) {
            if self.frame_part(*child)
                && let Some(bounds) = self.scene.content_bounds(*child)
            {
                area = area.union(bounds);
            }
        }
        let placed = area.to_pixel();
        Some(WindowShape {
            rect: Rect::new(
                placed.x.saturating_sub(output.x),
                placed.y.saturating_sub(output.y),
                placed.width,
                placed.height,
            ),
            radius: self.scene.transform(node)?.corner_radius,
        })
    }

    /// Adds the border ring of a window: a layer with no pixels of its own that carries the window's borders and is
    /// drawn over its frame, above its titlebar. A window placed in 3D or rotated about the depth axis has no ring:
    /// the renderers have no depth pass for a stroke, and its node's `skipped` list says so.
    fn push_ring(&self, window: WindowId, output: Rect, frame: &mut OutputFrame) {
        let Some(node) = self.windows.get(&window).and_then(|entry| entry.node) else {
            return;
        };
        let (Some(effects), Some(opacity)) = (self.scene.effects(node), self.scene.composed_opacity(node)) else {
            return;
        };
        if !self.scene.drawn(node) {
            return;
        }
        let (_, borders) = effects.split_borders();
        if borders.is_empty() {
            return;
        }
        let model = self.model(node, output);
        if model.is_some() && !self.spatial_effects.contains(&"border") {
            return;
        }
        let Some(shape) = self.window_shape(node, output) else {
            return;
        };
        // In 3D the ring is a rectangle of the window's own plane: the frame's local rectangle, placed by the node's
        // matrix as its content is.
        let (rect, model, space) = match (model, self.window_frame_local(node)) {
            (Some(model), Some(frame_local)) => (
                Rect::new(
                    shape.rect.x,
                    shape.rect.y,
                    frame_local.width.round() as u32,
                    frame_local.height.round() as u32,
                ),
                Some(Model {
                    matrix: model.matrix.mul(&Mat4::translation(frame_local.x, frame_local.y, 0.0)),
                    ..model
                }),
                LayerSpace::Plane {
                    node,
                    origin: (frame_local.x, frame_local.y),
                },
            ),
            (Some(_), None) => return,
            (None, _) => (
                shape.rect,
                None,
                LayerSpace::Flat {
                    origin: (f64::from(shape.rect.x + output.x), f64::from(shape.rect.y + output.y)),
                },
            ),
        };
        let mut ring = Solid::new(rect, Color::TRANSPARENT);
        ring.tint = Color::new(1.0, 1.0, 1.0, opacity.clamp(0.0, 1.0));
        ring.corner_radius = shape.radius;
        ring.effects = self.bent_effects(borders, node, space, (f64::from(rect.width), f64::from(rect.height)));
        ring.model = model;
        frame.push_layer(Layer::Solid(ring));
    }

    /// Whether `child`, a child of a window node, is a part of the window's frame: a decoration with a picture (a
    /// titlebar) that is not a layer over or under the window (`placement`), and that the window shows: it is visible and
    /// not wholly transparent. The window itself is not asked, so a hidden window has the frame it shows when shown, and a
    /// View of it draws that frame ([`Composer::window_frame_local`]).
    fn frame_part(&self, child: NodeId) -> bool {
        self.canvases.get(&child).is_some_and(|picture| picture.image.is_some())
            && self.scene.framed(child) != Some(false)
            && self.scene.visible(child) == Some(true)
            && self
                .scene
                .transform(child)
                .is_some_and(|transform| transform.opacity > 0.0)
    }

    /// The window's frame in its node's own plane: the node's rectangle together with the decoration children that are
    /// part of the frame, each where its offset puts it. [`Composer::window_shape`] is the same frame on the output.
    fn window_frame_local(&self, node: NodeId) -> Option<RectF> {
        let mut area = self.scene.bounds(node)?.to_f64();
        for child in self.scene.children(node).unwrap_or(&[]) {
            if self.frame_part(*child)
                && let (Some(bounds), Some(transform)) = (self.scene.bounds(*child), self.scene.transform(*child))
            {
                let bounds = bounds.to_f64();
                area = area.union(RectF::new(
                    bounds.x + transform.base.offset.x,
                    bounds.y + transform.base.offset.y,
                    bounds.width,
                    bounds.height,
                ));
            }
        }
        Some(area)
    }

    /// How a node is placed on `output`: `None` for a flat rectangle drawn in paint order, which
    /// is every node in a planar scene under the orthographic projection.
    fn model(&self, node: NodeId, output: Rect) -> Option<Model> {
        let world = self.spatial_world(node)?;
        Some(Model {
            matrix: Mat4::translation(-f64::from(output.x), -f64::from(output.y), 0.0).mul(&world),
            opaque: false,
        })
    }

    /// The node's world matrix when a matrix has to place it, `None` for a flat rectangle: a world matrix that keeps the
    /// node an upright rectangle (planar, its axes not turned) under the orthographic projection is drawn by the flat
    /// path. A node turned about the depth axis is placed by its matrix too, so the renderers draw it turned rather than
    /// as its bounding box.
    fn spatial_world(&self, node: NodeId) -> Option<Mat4> {
        let world = self.scene.world_matrix(node)?;
        let upright = world.m[0][1] == 0.0 && world.m[1][0] == 0.0;
        if world.is_planar() && upright && matches!(self.scene.projection_for(node)?, Projection::Orthographic) {
            return None;
        }
        Some(world)
    }

    /// The effects of `node` the renderer will not draw, one `<kind>: <reasons>` text each, in list order, then its mesh
    /// when the renderer draws none. A kind the renderer cannot draw at all is `unsupported-by-renderer`. An effect of a
    /// kind the renderer does not draw on a layer a matrix places (a filter, a shader or a program on a GPU renderer,
    /// every kind on the software renderer) is `unsupported-effect-on-3d`, and the layer is drawn without it. A `filter`
    /// whose blur the renderer does not draw (it lists `filter` for the grade) is `unsupported-filter-blur`. An effect
    /// with several reasons names all of them, joined by `, `.
    fn skipped_effects(&self, node: NodeId) -> Vec<String> {
        let mesh = self.skipped_mesh(node);
        let Some(effects) = self.scene.effects(node) else {
            return mesh.into_iter().collect();
        };
        let in_3d = self.spatial_world(node).is_some();
        effects
            .passes()
            .iter()
            .filter_map(|pass| {
                let name = pass.name();
                let mut reasons = Vec::new();
                if !self.effect_kinds.contains(&name) {
                    reasons.push(SKIPPED_BY_RENDERER.to_owned());
                }
                if let Pass::Filter(filter) = pass
                    && filter.blur > 0.0
                    && self.effect_kinds.contains(&name)
                    && !self.filter_blur
                {
                    reasons.push(SKIPPED_FILTER_BLUR.to_owned());
                }
                if in_3d && !self.spatial_effects.contains(&name) {
                    reasons.push(SKIPPED_ON_3D.to_owned());
                }
                // A shader or program the watchdog switched off or a renderer could not build is named with its reason; a
                // renderer that draws no shaders or programs has already said so above.
                let key = match pass {
                    Pass::Shader(shader) => Some(shader.key()),
                    Pass::Program(program) => Some(program.key()),
                    _ => None,
                };
                if let Some(key) = key
                    && self.effect_kinds.contains(&name)
                    && let Some(reason) = self.shader_skip_reason(key)
                {
                    reasons.push(reason);
                }
                (!reasons.is_empty()).then(|| format!("{name}: {}", reasons.join(", ")))
            })
            .chain(mesh)
            .collect()
    }

    /// Tells the composer which effect kinds the active renderer draws on a layer a matrix places. The compositor calls
    /// it once, from the backend, with [`Self::set_effect_kinds`].
    pub fn set_spatial_effects(&mut self, kinds: &'static [&'static str]) {
        self.spatial_effects = kinds;
    }

    /// Tells the composer which effect kinds the active renderer draws, and publishes them on the main seat's
    /// read-only `effect_kinds` so a plugin can adapt before it sets an effect. The compositor calls it once, from the
    /// backend, before any frame; the next [`Self::publish_skipped_effects`] names what is not drawn.
    pub fn set_effect_kinds(&mut self, kinds: &'static [&'static str]) {
        self.effect_kinds = kinds;
        self.publish_effect_kinds();
    }

    /// Tells the composer whether the active renderer blurs what a `filter` effect paints. The compositor calls it once, from
    /// the backend, with [`Self::set_effect_kinds`]; the next [`Self::publish_skipped_effects`] names a filter's blur when it
    /// is not drawn.
    pub fn set_filter_blur(&mut self, drawn: bool) {
        self.filter_blur = drawn;
    }

    /// Tells the composer whether the tree accepts a `shader` effect, and publishes it on the main seat's read-only
    /// `user_shaders`. The compositor calls it once, from the `compositor.user-shaders` setting, before any frame.
    pub fn set_user_shaders(&mut self, accepted: bool) {
        self.user_shaders = accepted;
        self.publish_user_shaders();
    }

    /// Publishes the seat's `effect_kinds` when it differs from what the seat holds.
    fn publish_effect_kinds(&mut self) {
        let Some(seat) = self.main_seat else {
            return;
        };
        let value = TreeValue::ListText(self.effect_kinds.iter().map(|kind| (*kind).to_owned()).collect());
        self.write(seat, member::seat::EFFECT_KINDS, value);
    }

    /// Publishes the seat's `user_shaders` when it differs from what the seat holds.
    fn publish_user_shaders(&mut self) {
        let Some(seat) = self.main_seat else {
            return;
        };
        self.write(seat, member::seat::USER_SHADERS, TreeValue::Bool(self.user_shaders));
    }

    /// Publishes each node's read-only `skipped` list when it changes. A node whose effects the
    /// renderer cannot draw gets the list; a node that stops needing it gets the empty list back.
    /// Only a change is published, so a steady scene sends nothing. Called once per frame, after
    /// the tree's writes and the placement have settled.
    pub fn publish_skipped_effects(&mut self) {
        let mut now = BTreeMap::new();
        for node in self.scene.effect_nodes() {
            let skipped = self.skipped_effects(node);
            if !skipped.is_empty() {
                now.insert(node, skipped);
            }
        }
        let cleared: Vec<NodeId> = self
            .skipped_published
            .keys()
            .filter(|node| !now.contains_key(node))
            .copied()
            .collect();
        for node in cleared {
            self.skipped_published.remove(&node);
            self.write_skipped(node, Vec::new());
        }
        for (node, skipped) in now {
            if self.skipped_published.get(&node) != Some(&skipped) {
                self.skipped_published.insert(node, skipped.clone());
                self.write_skipped(node, skipped);
            }
        }
    }

    /// Stores a node's `skipped` list and queues it for the next change batch. A node that is
    /// gone has nothing to write: its destruction is already queued.
    fn write_skipped(&mut self, node: NodeId, skipped: Vec<String>) {
        if self.scene.contains(node) {
            self.write(node, member::node::SKIPPED, TreeValue::ListText(skipped));
        }
    }

    /// The transform a window's node should reach: its base transform placed at its geometry.
    fn target(entry: &WindowNode) -> VisualTransform {
        // The plugin's visuals and the client's and rule's factors live in their own fields and
        // are folded in here, so a placement that rewrites the placement's own transform never
        // clobbers them.
        let mut transform = entry.transform;
        let (plugin_x, plugin_y) = entry.plugin_offset;
        transform.base.offset = Vec3::new(
            f64::from(entry.geometry.x) + plugin_x,
            f64::from(entry.geometry.y) + plugin_y,
            transform.base.offset.z,
        );
        let scale = f64::from(entry.plugin_scale);
        transform.base.scale.x *= scale;
        transform.base.scale.y *= scale;
        transform.opacity *= entry.plugin_opacity * entry.surface_alpha * entry.rule_opacity;
        transform
    }

    /// Makes a window's node match its state, landing every change at once.
    ///
    /// `force` re-damages the node even when nothing it holds changed, which is what
    /// a commit means: the buffer handle is the same, its pixels are not.
    fn sync(&mut self, window: WindowId, force: bool) {
        self.sync_with(window, force, false);
    }

    /// Makes a window's node match its state, animating its transform towards a placement.
    fn sync_animated(&mut self, window: WindowId) {
        self.sync_with(window, false, true);
    }

    /// The body of [`Self::sync`]: `animate` tweens the transform rather than landing it.
    fn sync_with(&mut self, window: WindowId, force: bool, animate: bool) {
        let Some(entry) = self.windows.get(&window) else {
            return;
        };
        if entry.closing.is_some() {
            // A closing window keeps its node and picture until its fade ends. Its
            // stacking position is the scene's sibling order, set by `set_stacking`.
            return;
        }

        let content = if entry.visible { entry.content } else { None };
        let node = entry.node;
        let transform = self.placed_target(entry);
        let Some(content) = content else {
            if let Some(node) = node {
                self.cancel_tracks(window);
                self.drop_node(node);
            }
            if let Some(entry) = self.windows.get_mut(&window) {
                entry.forget_node();
            }
            return;
        };
        let size = self
            .windows
            .get(&window)
            .map_or(content.size, |entry| Self::frame_size(entry, content));
        let bounds = Rect::from_size(size);
        match node {
            Some(node) => {
                // The window keeps its node: a size change moves the node's bounds, so its id and
                // the tree's view of it stay the same. The size is the window geometry the client set, so a plugin's
                // write of it survives a commit that leaves the geometry as it was.
                let resized = self.windows.get(&window).and_then(|entry| entry.applied_size) != Some(size);
                // A window that presents keeps its presented rectangle: its node is where the plugin's timed write has it.
                let presenting = self.windows.get(&window).is_some_and(|entry| entry.presenting);
                if resized && !presenting {
                    if self.scene.bounds(node) != Some(bounds) {
                        let _ = self.scene.set_bounds(node, bounds);
                    }
                    if let Some(entry) = self.windows.get_mut(&window) {
                        entry.applied_size = Some(size);
                    }
                }
                if presenting {
                    self.settle_presentation(window);
                }
                if force && let Some(current) = self.scene.transform(node).copied() {
                    let _ = self.scene.set_transform(node, current);
                }
                self.apply_extents(window);
                self.sync_toplevel_surface(window);
                self.publish_geometry(window);
                self.retarget(window, animate);
                self.sync_tree(TreeOwner::Window(window));
            }
            None => {
                // The window has no node yet: it gets one and takes its target at once, except that
                // a window which maps fades in from transparent. The id is taken first, so an
                // exhausted allocator leaves the window without a node.
                let Some(id) = self.node_ids.allocate() else {
                    log::warn!(area = "render", %window, "no compositor node id is left; the window is not drawn");
                    return;
                };
                let fades_in = self.builtin_motion_plays() && self.motion_policy.map_fade_ms > 0;
                let mut spec_transform = transform;
                if fades_in {
                    spec_transform.opacity = 0.0;
                }
                let spec = NodeSpec {
                    parent: None,
                    bounds,
                    transform: spec_transform,
                    effects: Effects::new(),
                    kind: NodeKind::Visual,
                    visible: true,
                    clip: false,
                    input: true,
                };
                match self.create(id, spec, class::WINDOW) {
                    Ok(()) => {
                        let (title, app_id) = match self.windows.get(&window) {
                            Some(entry) => (entry.title.clone(), entry.app_id.clone()),
                            None => (String::new(), String::new()),
                        };
                        self.tree_ready.push(id);
                        self.write(
                            id,
                            member::window::TOPLEVEL_ID,
                            TreeValue::Text(window.toplevel_identifier()),
                        );
                        for (key, value) in [(member::window::TITLE, title), (member::window::APP_ID, app_id)] {
                            // An empty text is the schema's default, which the node reads without a write.
                            if !value.is_empty() {
                                self.write(id, key, TreeValue::Text(value));
                            }
                        }
                        if let Some(entry) = self.windows.get_mut(&window) {
                            entry.node = Some(id);
                            entry.applied_size = Some(size);
                            entry.applied_extents = (None, None);
                            entry.applied_base = Some(Self::target(entry).base);
                        }
                        let fade = fades_in.then_some(self.motion_policy.map_fade_ms);
                        let held = self.hold_for_placement(window, id, fade);
                        self.apply_extents(window);
                        self.sync_toplevel_surface(window);
                        self.publish_geometry(window);
                        if fades_in && !held {
                            self.retarget_over(window, true, self.motion_policy.map_fade_ms);
                        }
                        self.sync_tree(TreeOwner::Window(window));
                        self.publish_relations(window);
                        self.publish_decoration(window);
                        self.publish_appmenu(window);
                        self.publish_blur_region(window);
                        self.publish_size_hints(window);
                        self.publish_dialogs_of(window);
                    }
                    Err(error) => {
                        log::warn!(area = "render", %window, ?error, "the window's node is refused; it is not drawn");
                    }
                }
            }
        }
    }

    /// A window's node's transform as the scene holds it now, mid-tween while a property animates. `None` when
    /// the window has no node.
    fn pose(&self, window: WindowId) -> Option<Pose> {
        let node = self.windows.get(&window)?.node?;
        let transform = *self.scene.transform(node)?;
        Some(Pose { transform })
    }

    /// What the layers of a window's surface tree are drawn with, or `None` when the window has no pose.
    fn window_paint<'a>(
        &self,
        window: WindowId,
        entry: &'a WindowNode,
        node: NodeId,
        output: Rect,
    ) -> Option<Paint<'a>> {
        let pose = self.pose(window)?;
        Some(Paint {
            output,
            node,
            tree: &entry.tree,
            tint: pose.transform.tint,
            scale: self.presented_scale(entry),
        })
    }

    /// Adds the layers of a window's surface tree to `frame`, without its popups: the surfaces behind the toplevel
    /// surface, the toplevel surface, then every other surface above it, each in paint order. Its popups are drawn
    /// above every window and the `top` layer ([`Composer::push_window_popups`]).
    fn push_window(&self, paint: &Paint, entry: &WindowNode, frame: &mut OutputFrame, spatial: &mut bool) {
        let (node, output) = (paint.node, paint.output);
        let Some(transform) = self.scene.transform(node).copied() else {
            return;
        };
        self.push_children(paint, node, true, false, frame, spatial);
        let own = match &entry.closing {
            Some(closing) => Some((closing.source.clone(), closing.content, entry.snapshot_key.clone())),
            // A window whose client has committed content but no buffer has no pixels to draw.
            None => entry
                .content
                .zip(entry.buffer.clone())
                .map(|(content, source)| (source, content, Some(entry.track.key()))),
        };
        if let Some((source, content, key)) = own {
            let (x, y) = entry.surface_offset;
            // The window's borders are drawn over its whole frame by a layer of their own (`push_ring`), so the
            // content's layer carries the rest of the chain. The content, and with it the corner radius, is
            // rounded to the frame, not to its own rectangle, when the window has a titlebar above it.
            let (effects, _) = self.scene.effects(node).map(Effects::split_borders).unwrap_or_default();
            let radius = transform.corner_radius;
            let silhouette = (radius > 0.0 || effects.has_frame_shadow())
                .then(|| self.window_shape(node, output))
                .flatten()
                .map(|shape| shape.rect);
            let scale = self.presented_scale(entry);
            let fade = self.dissolve_progress(entry);
            // A picture the window showed before its client committed a new size stays under the new one while that fades in.
            if fade < 1.0
                && let Some((held_source, held_content, held_local, held_key)) = self.dissolve_drawn(entry, node)
            {
                let held = Drawn {
                    source: held_source,
                    content: held_content,
                    local: Some(held_local),
                    opacity: transform.opacity,
                    corner_radius: radius,
                    silhouette,
                    effects: Effects::new(),
                    key: Some(held_key),
                };
                self.push_surface(paint, node, held, frame, spatial);
            }
            let drawn = Drawn {
                source,
                content,
                // The picture is stretched to the node's rectangle while the window presents.
                local: Some(present::stretched(
                    Rect::new(-x, -y, content.size.width, content.size.height),
                    scale,
                )),
                // The window's placed pose, mid-tween, not its target.
                opacity: transform.opacity * fade,
                corner_radius: radius,
                silhouette,
                effects,
                key,
            };
            self.push_surface(paint, node, drawn, frame, spatial);
        }
        self.push_children(paint, node, false, true, frame, spatial);
    }

    /// Adds the layers of the surfaces under `parent` that paint behind it (`behind`) or in front of it, each with
    /// the surfaces under it. `skip_popups` leaves out the popups that hang straight from `parent`: a layer surface's
    /// popups are drawn above everything, and a window's above every window and the `top` layer ([`STACKING`]).
    fn push_children(
        &self,
        paint: &Paint,
        parent: NodeId,
        behind: bool,
        skip_popups: bool,
        frame: &mut OutputFrame,
        spatial: &mut bool,
    ) {
        for child in self.scene.children(parent).unwrap_or(&[]) {
            // A surface the plugin hid is not drawn, and neither is anything that hangs from it.
            if self.scene.behind(*child) != Some(behind) || self.scene.visible(*child) == Some(false) {
                continue;
            }
            let Some(surface) = paint
                .tree
                .keys
                .get(child)
                .and_then(|key| paint.tree.list.iter().find(|surface| surface.key == *key))
            else {
                continue;
            };
            if skip_popups && surface.role == TreeSurfaceRole::Popup {
                continue;
            }
            self.push_tree_surface(paint, *child, surface, frame, spatial);
        }
    }

    /// Adds the layers of the popups that hang straight from `parent`, each with the surfaces under it: those on the
    /// `side` of `parent` the plugin put them on (`Some(true)` behind it), or all of them.
    fn push_popups(
        &self,
        paint: &Paint,
        parent: NodeId,
        side: Option<bool>,
        frame: &mut OutputFrame,
        spatial: &mut bool,
    ) {
        for child in self.scene.children(parent).unwrap_or(&[]) {
            if self.scene.visible(*child) == Some(false)
                || side.is_some_and(|behind| self.scene.behind(*child) != Some(behind))
            {
                continue;
            }
            let Some(surface) = paint
                .tree
                .keys
                .get(child)
                .and_then(|key| paint.tree.list.iter().find(|surface| surface.key == *key))
            else {
                continue;
            };
            if surface.role == TreeSurfaceRole::Popup {
                self.push_tree_surface(paint, *child, surface, frame, spatial);
            }
        }
    }

    /// Adds the layers of one surface of a tree: what paints behind it, its own pixels, and what paints in front.
    fn push_tree_surface(
        &self,
        paint: &Paint,
        node: NodeId,
        surface: &TreeSurface,
        frame: &mut OutputFrame,
        spatial: &mut bool,
    ) {
        self.push_children(paint, node, true, false, frame, spatial);
        // A surface of the tree takes the root's opacity and its own factors, and none of the root's effects or corner
        // radius: a shadow belongs to the toplevel, and a menu is not rounded by its window.
        let drawn = Drawn {
            source: surface.source.clone(),
            content: surface.content,
            key: paint
                .tree
                .nodes
                .get(&surface.key)
                .map(|tree_node| tree_node.track.key()),
            local: self.stretched_local(paint, node, surface),
            opacity: self.opacity_within(paint.node, node),
            corner_radius: 0.0,
            silhouette: None,
            effects: Effects::new(),
        };
        self.push_surface(paint, node, drawn, frame, spatial);
        self.push_children(paint, node, false, false, frame, spatial);
    }

    /// Where a surface of a presenting window's tree is drawn in its own plane: its rectangle stretched with the window's, from
    /// the corner of the window's plane, as the toplevel's picture is. A client that draws its page in a subsurface (a browser)
    /// shows it grow or shrink with the window, whatever its toplevel surface holds. `None` while the window does not present, and
    /// for a popup and what hangs from one: a menu keeps its size.
    fn stretched_local(&self, paint: &Paint, node: NodeId, surface: &TreeSurface) -> Option<Rect> {
        if paint.scale == (1.0, 1.0) {
            return None;
        }
        let mut up = surface;
        loop {
            if up.role != TreeSurfaceRole::Subsurface {
                return None;
            }
            match up.parent {
                None => break,
                Some(parent) => up = paint.tree.list.iter().find(|candidate| candidate.key == parent)?,
            }
        }
        // Where the surface starts in the window's plane: the places of the surfaces between it and the window, added.
        let (mut x, mut y) = (0.0, 0.0);
        let mut current = node;
        while current != paint.node {
            let transform = self.scene.transform(current)?;
            x += transform.base.offset.x;
            y += transform.base.offset.y;
            current = self.scene.parent(current)?;
        }
        let (x, y) = (x.round() as i32, y.round() as i32);
        let size = surface.content.size;
        Some(present::stretched(Rect::new(x, y, size.width, size.height), paint.scale).translate(-x, -y))
    }

    /// The product of the opacities from `node` up to `root` inclusive.
    fn opacity_within(&self, root: NodeId, node: NodeId) -> f32 {
        let mut opacity = 1.0;
        let mut current = Some(node);
        while let Some(id) = current {
            opacity *= self.scene.transform(id).map_or(1.0, |transform| transform.opacity);
            current = if id == root { None } else { self.scene.parent(id) };
        }
        opacity
    }

    /// Adds the layer of one surface of a window where the scene places its node now, unless it is on another
    /// output or cannot be drawn.
    fn push_surface(&self, paint: &Paint, node: NodeId, drawn: Drawn, frame: &mut OutputFrame, spatial: &mut bool) {
        let output = paint.output;
        let placed = match drawn.local {
            Some(local) => self.scene.project_local(node, local),
            None => self.scene.content_bounds(node),
        };
        let Some(placed) = placed.map(RectF::to_pixel) else {
            return;
        };
        let mut dst = Rect::new(
            placed.x.saturating_sub(output.x),
            placed.y.saturating_sub(output.y),
            placed.width,
            placed.height,
        );
        // A surface drawn in 3D is placed by the node's matrix, which maps the node's own plane: the picture starts
        // where the node's plane puts it.
        let model = self.model(node, output).map(|mut model| {
            if let Some(local) = drawn.local {
                model.matrix = model
                    .matrix
                    .mul(&Mat4::translation(f64::from(local.x), f64::from(local.y), 0.0));
            }
            model
        });
        let on_output = match model {
            // A projected surface's flat rectangle says nothing about where it lands.
            Some(_) => self
                .scene
                .absolute_bounds(node)
                .is_some_and(|bounds| bounds.intersection(output).is_some()),
            None => dst.intersection(Rect::new(0, 0, output.width, output.height)).is_some(),
        };
        if !on_output {
            return;
        }
        if model.is_some() && !*spatial {
            // A tilted surface's pixels can land anywhere on the output, so while one is on it the whole output is
            // repainted rather than its flat rectangle.
            frame.push_damage(Rect::new(0, 0, output.width, output.height));
            *spatial = true;
        }
        let origin = drawn
            .local
            .map_or((0.0, 0.0), |local| (f64::from(local.x), f64::from(local.y)));
        let (silhouette, space) = match model {
            Some(_) => {
                // A layer a matrix places is a rectangle of its node's plane the size of its picture there, and the
                // frame it is rounded to is stated in that plane, from the layer's corner.
                let size = match drawn.local {
                    Some(local) => Size::new(local.width, local.height),
                    None => self
                        .scene
                        .bounds(node)
                        .map_or(Size::new(dst.width, dst.height), |bounds| {
                            Size::new(bounds.width, bounds.height)
                        }),
                };
                dst = Rect::new(dst.x, dst.y, size.width, size.height);
                let silhouette = drawn
                    .silhouette
                    .and_then(|_| self.window_frame_local(node))
                    .map(|frame| {
                        Rect::new(
                            dst.x + (frame.x - origin.0).round() as i32,
                            dst.y + (frame.y - origin.1).round() as i32,
                            frame.width.round() as u32,
                            frame.height.round() as u32,
                        )
                    });
                (silhouette, LayerSpace::Plane { node, origin })
            }
            None => (
                drawn.silhouette,
                LayerSpace::Flat {
                    origin: (f64::from(dst.x + output.x), f64::from(dst.y + output.y)),
                },
            ),
        };
        let effects = self.bent_effects(
            drawn.effects,
            node,
            space,
            (f64::from(dst.width), f64::from(dst.height)),
        );
        frame.push_layer(Layer::Surface(Surface {
            source: drawn.source,
            src: drawn.content.src,
            dst,
            transform: drawn.content.transform,
            opacity: drawn.opacity,
            tint: paint.tint,
            corner_radius: drawn.corner_radius,
            silhouette,
            effects,
            model,
            secure: self.secure_scope.contains(&node),
            content: drawn.key,
        }));
    }
}

/// The picture a View's capture draws in place of a secure node's pixels: the neutral grey an output capture draws
/// over a secure layer ([`SecureTreatment::Mask`]). One texel is enough, as the view renderer stretches a picture over
/// its node's bounds.
fn secure_mask() -> Image {
    Image::new(Size::new(1, 1), 4, vec![128, 128, 128, 255]).expect("a one-pixel image is valid")
}

/// Whether two transforms have the same depth, rotation and scale: what the compositor's placement of a window sets
/// beside its x and y.
fn same_depth_rotation_scale(a: &gnoblin_types::Transform, b: &gnoblin_types::Transform) -> bool {
    a.offset.z == b.offset.z && a.rotation == b.rotation && a.scale == b.scale
}

/// A global rectangle in an output's own coordinates.
fn local(rect: Rect, output: Rect) -> Rect {
    rect.translate(-output.x, -output.y)
}

/// A window's node as the scene holds it this frame: its transform, which a running tween moves.
struct Pose {
    transform: VisualTransform,
}

/// What one surface tree's layers are drawn with: the output, the root of the tree and the look every surface of it
/// shares.
struct Paint<'a> {
    output: Rect,
    /// The node at the root of the tree: a window's, or a layer surface's.
    node: NodeId,
    /// The tree's surfaces and the node of each.
    tree: &'a SurfaceTree,
    tint: Color,
    /// How much the window's rectangle stretches its pictures while it presents ([`Composer::presented_scale`]); one for a
    /// layer surface and for a window that does not present.
    scale: (f64, f64),
}

/// What one surface's layer shows, which differs between the toplevel surface and the rest of the tree.
struct Drawn {
    source: SurfaceSource,
    content: Content,
    /// Where the picture sits in its node's own plane when it does not start at the node's corner: the toplevel
    /// surface of a window whose node is the window geometry starts at the geometry's offset, negated.
    local: Option<Rect>,
    opacity: f32,
    corner_radius: f32,
    /// The window's frame the corner radius rounds, when the layer is one part of a decorated window.
    silhouette: Option<Rect>,
    effects: Effects,
    /// Names the pixels so a renderer can keep their texture; see [`ContentKey`].
    key: Option<Arc<ContentKey>>,
}

/// What waits for its place in the paint order while windows are drawn.
enum QueuedLayer {
    /// A canvas node's picture.
    Canvas(NodeId),
    /// A window's border ring, which is drawn over its whole frame, after its titlebar.
    Ring(WindowId),
}

/// A window's frame on one output: the rounded shape its content, its decoration children, its borders and, when it
/// asks for the frame, its shadow share.
struct WindowShape {
    /// The frame's rectangle, in the output's logical space.
    rect: Rect,
    /// The corner radius of the frame, in logical pixels; 0 for square corners.
    radius: f32,
}

/// Whether a scale can be drawn at all. The renderer draws a window at its scaled bounds, so
/// a zero component collapses it, a non-finite one has no bounds, and a negative one would
/// mirror content that the software renderer does not flip. Each is refused as `invalid-scale`.
fn is_drawable_scale(scale: Vec3) -> bool {
    [scale.x, scale.y, scale.z]
        .iter()
        .all(|component| component.is_finite() && *component > 0.0)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "decorated_window_tests.rs"]
mod decorated_window_tests;

#[cfg(test)]
#[path = "surface_tree_tests.rs"]
mod surface_tree_tests;

#[cfg(test)]
#[path = "window_node_tests.rs"]
mod window_node_tests;

#[cfg(test)]
#[path = "window_picture_tests.rs"]
mod window_picture_tests;

#[cfg(test)]
#[path = "present_tests.rs"]
mod present_tests;

#[cfg(all(test, feature = "gles"))]
#[path = "view_gpu_tests.rs"]
mod view_gpu_tests;

#[cfg(test)]
#[path = "idle_cost_tests.rs"]
mod idle_cost_tests;
