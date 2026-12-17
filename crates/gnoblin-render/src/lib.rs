//! Pure scene graph, visual transforms, effects, damage and the tween player
//! for the Gnoblin compositor.
//!
//! This crate is the scene-side half of the renderer and contains no GPU code: no GL, no Smithay type,
//! no output, no clock. The composer in `gnoblin-backend` (`render/compose.rs`) turns the scene this crate
//! describes into each output's frame, a renderer crate performs the draw calls, `gnoblin-compositor` drives
//! [`TweenPlayer::advance`] from its frame clock, and [`Scene::take_damage`] is forwarded to the renderer.
//!
//! Every rectangle, point, transform, vector, compositing scale and output
//! identity comes from `gnoblin-types`; this crate adds only what a scene needs
//! (a node's visual properties, effects, damage and tracks).
//!
//! # What it guarantees
//!
//! - **3D by default.** A node carries a three-axis offset, rotation and scale
//!   plus a draw depth, and may be a space with a perspective camera. Every node
//!   is placed by a 4x4 matrix; a flat scene is the orthographic case at depth
//!   zero and draws exactly as before. Only a non-finite or non-invertible
//!   transform is refused, with the code `unsupported-3d`
//!   ([`gnoblin_types::Unsupported3d::CODE`]) on the value that caused it.
//! - **Damage follows the transform.** Every mutation damages the projected
//!   pixel bounds of the node and its descendants before and after the change,
//!   so a move damages the pixels it left and the pixels it entered, and a
//!   removal damages the whole subtree. Ancestors are marked dirty for
//!   recomputation but add no rectangles of their own. A bounded merge and a
//!   per-output cap degrade to full damage instead of dropping rectangles, and a
//!   perspective camera degrades its outputs to full damage directly.
//! - **Every track ends exactly once.** A started track is either live or in the
//!   ended queue, and every path out of the live map produces one
//!   [`TrackEnd`]. A closed node's tracks end with
//!   [`TrackEndReason::TargetGone`], which is the plan's "every animation ends
//!   and reports `finished`" rule made structural.
//! - **One writer per component.** Two tracks may animate one node only when
//!   they write disjoint components; starting a track on an owned property ends
//!   the older one with [`TrackEndReason::Superseded`]. Tracks advance in
//!   ascending id order, so a frame does not depend on map iteration order.
//! - **Hit testing is the inverse of rendering.** [`Scene::hit_test`] maps the
//!   point through the inverse of the same matrix chain, so a hit cannot
//!   disagree with the drawn position.
//! - **A window is a window node's subtree.** The scene never holds a `window` node with another `window` node above it
//!   ([`SceneError::WindowNested`]), whoever moves it, and the plugin's transactions cannot make a `window` or a `surface`
//!   node (`not-owner`), so the compositor's window nodes are the only ones. [`Scene::subtree_extent`] is the rectangle a
//!   window's subtree draws into. See `DESIGN.md`.
//!
//! # Modules
//!
//! | Module | Owns |
//! |---|---|
//! | `scene` | The node tree, transforms, damage recording, hit testing |
//! | `damage` | Per-output damage rectangles and the merge rule |
//! | `tween` | Animation tracks and their terminal reports |
//! | `effect` | Per-node visual effects (shadow, border, background, filter, shader, program) |
//! | `property` | Typed visual property values and their kinds |
//! | `camera`, `matrix` | Perspective and orthographic projection, 4x4 matrices |
//! | `easing` | Timing curves for tracks |
//!
//! # Frame hand-off
//!
//! The consumer is `crates/gnoblin-backend/src/render/compose.rs`. Per iteration it
//! calls `Composer::begin_frame`, which takes the scene's damage once. For each
//! output it calls `compose`, which clips each damaged rectangle to output-local
//! pixels and then walks windows in stacking order. Each visible window with
//! content and a buffer becomes one surface layer at `geometry - output.origin`.
//! A window whose world matrix is not planar, or whose projection is not
//! orthographic, carries a model and forces full-output repaint. A rotated window
//! is skipped by the software path. The cursor is drawn above all windows.
//!
//! # Failure modes first
//!
//! Each entry is a way this crate could be wrong, and the test that covers it:
//!
//! 1. A track never finishes when its node closes:
//!    `tween::tests::closing_a_node_finishes_its_tracks_without_writing_to_it`,
//!    `tween::tests::finish_node_reports_a_closure_in_the_same_turn`.
//! 2. Two tracks fight over one property nondeterministically:
//!    `tween::tests::a_new_track_supersedes_the_previous_one_deterministically`,
//!    `tween::tests::a_uniform_scale_track_supersedes_an_axis_track_and_the_other_axis_survives`.
//! 3. Damage misses a child of a transformed parent:
//!    `scene::tests::damage_covers_a_child_of_a_transformed_parent`.
//! 4. An effect pass with a value outside its range, or a shadow with a depth offset, is accepted:
//!    `effect::tests::a_filter_is_validated_by_field_and_its_blur_pads_the_node`,
//!    `effect::tests::a_3d_shadow_offset_is_refused_by_name`.
//! 5. Retarget jumps the value: `tween::tests::retarget_never_jumps_the_value`.
//! 6. A move leaves the old pixels behind:
//!    `scene::tests::damage_covers_where_a_node_was_before_it_moved`.
//! 7. Removing a node leaves its subtree on screen:
//!    `scene::tests::removing_a_node_damages_its_whole_subtree`.
//! 8. Damage silently drops rectangles past a cap, or keeps a tight rectangle
//!    under a perspective camera:
//!    `scene::tests::the_damage_cap_degrades_to_full_output_instead_of_dropping_rectangles`,
//!    `scene::tests::a_perspective_camera_falls_back_to_full_damage`.
//! 9. A 3D value is silently dropped instead of stored, or a 2D-only effect
//!    accepts depth and draws the wrong thing:
//!    `scene::tests::a_depth_transform_is_accepted_and_stored`,
//!    `scene::tests::a_depth_property_write_is_stored`,
//!    `scene::tests::a_perspective_space_is_accepted_and_a_bad_field_of_view_is_refused`,
//!    `tween::tests::a_depth_track_starts_and_reaches_its_target`,
//!    `effect::tests::a_3d_shadow_offset_is_refused_by_name`.
//! 10. Damage is computed from an untransformed rectangle:
//!     `scene::tests::damage_covers_a_child_of_a_transformed_parent`,
//!     `scene::tests::an_effect_change_damages_the_padding_a_shadow_draws_outside_the_bounds`.
//! 11. A cancelled track still applies its target, or reports twice:
//!     `tween::tests::cancel_reports_once_and_leaves_the_value`.
//! 12. A zero-duration or delayed track never settles:
//!     `tween::tests::a_zero_duration_track_completes_at_start`,
//!     `tween::tests::a_delayed_track_holds_its_start_value_until_the_delay_passes`.
//! 13. A spring or Bezier curve jumps off its endpoints:
//!     `easing::tests::every_easing_hits_both_endpoints`.
//! 14. A duplicate node replaces a live one:
//!     `scene::tests::a_duplicate_node_and_a_missing_parent_are_refused`.
//! 15. A non-finite value reaches geometry:
//!     `scene::tests::a_non_finite_transform_is_refused`,
//!     `property::tests::a_non_finite_value_is_refused`.
//! 16. A hit test misses a transformed node:
//!     `scene::tests::hit_testing_goes_through_the_inverse_transform`,
//!     `scene::tests::a_rotated_parent_is_hit_through_the_inverse_rotation`.
//!
//! # Model test
//!
//! `model_test::the_scene_and_the_player_keep_their_invariants` drives a scene
//! and a player through a deterministic sequence (a fixed-seed generator, no
//! time, no threads) of inserts, removals, transforms, property writes, sibling
//! reorders, track starts, cancellations, retargets and ticks. After every step it
//! asserts that the damage covers every node whose projected bounds changed, and
//! at the end that every started track produced exactly one terminal report with
//! its own id. It prints its counts with `--nocapture`.
//!
//! # Deliberate choices the plan leaves open
//!
//! - **"Minimal damage set"** is a greedy, order-independent merge that costs at
//!   most a doubling of the redrawn area per merge, with a per-output cap that
//!   degrades to full damage. An exact minimum rectilinear cover is not
//!   attempted; damage is allowed to be too large and never too small.
//! - **Composition** is exclusive ownership per transform component rather than
//!   additive tracks, and the newest track wins. The plan asks for a documented,
//!   deterministic rule, not a particular one.
//! - **Retarget** starts from the value last applied to the node, at the tick
//!   boundary, and does not preserve velocity. It therefore cannot jump, and a
//!   retarget consumes no time.
//! - **A spring's** `stiffness`, `damping` and `mass` are measured in normalised
//!   progress, so a track's duration time-scales the same motion. The guide does
//!   not define spring parameters; the formula is documented on
//!   [`Easing::Spring`].

mod camera;

mod damage;
mod effect;
mod matrix;
mod mesh;
pub mod pixels;
mod scene;
pub mod scene_ids;
pub mod transaction;
pub mod tree_classes;
pub mod tree_effects;
pub mod tree_revision;
pub mod tree_wire;
mod tween;

#[cfg(test)]
mod model_test;

/// Projection types: the camera, its projection and its error.
pub use camera::{Camera, CameraError, Projection};

/// Damage rectangles per output and the merge helper.
pub use damage::{Damage, OutputDamage, merge_rects};
/// Per-node visual effects (shadow, border, background, filter, shader, program) and their limits.
pub use effect::{
    Border, EffectError, EffectExtent, Effects, FilterParams, MAX_BLUR_RADIUS, MAX_GRADE, MAX_PASSES, MAX_PROGRAM_PAD,
    MAX_PROGRAM_PASSES, MAX_PROGRAMS, MAX_SHADER_PARAMS, MAX_SHADER_SOURCE_BYTES, MAX_SHADERS, MAX_SINGLE, MAX_STACKED,
    PROGRAM_DOWNSCALES, Pass, PassInput, Program, ProgramPass, ShaderKey, ShaderPass, Shadow,
};
/// Geometry and identity types re-exported from `gnoblin-types`.
pub use gnoblin_types::{OutputId, PointF, Rect, RectF, Scale, Transform, Unsupported3d, Unsupported3dField, Vec3};
/// The 4x4 matrix every node placement is expressed in.
pub use matrix::Mat4;
/// A node drawn as a grid of moved vertices, and its limits.
pub use mesh::{MAX_MESH_CELLS, MAX_MESH_OFFSET, Mesh};
/// The node tree, its node kinds, the bands a node is drawn in, hit results, the scene error type, what the scene hands
/// over of a buffer's picture and what changed of a node itself.
pub use scene::{
    Band, DEFAULT_DAMAGE_RECT_LIMIT, Hit, Node, NodeKind, NodeSpec, OwnChange, PixelsUpdate, Scene, SceneError,
    YieldingPick,
};
/// Who may create, move and destroy a node: the compositor or the plugin.
pub use scene_ids::Actor;
/// Animation tracks: the player, its specs and its terminal reports.
pub use tween::{TrackEnd, TrackEndReason, TrackError, TrackSettle, TrackSpec, TrackStart, TweenPlayer};

gnoblin_log::logger!(log = "render");
