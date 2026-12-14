//! A frame turned into the list of draws the Vulkan renderer records.
//!
//! Planning is pure: it reads an [`OutputFrame`] and the sizes of the textures that could be
//! created, and produces the draws, their uniform blocks and their per-quad vertex data. It
//! calls no driver, so everything here is tested without a device.
//!
//! # What a plan decides
//!
//! - **Damage** is clipped to the output and made disjoint. A frame's damage rectangles may
//!   overlap, and drawing a translucent layer once per rectangle would blend it twice where
//!   they do. Pixman clips to the union and GLES repeats the background under every
//!   rectangle; disjoint rectangles give the union's result without a second code path.
//! - **Order** is the frame's: for every damage rectangle, the layers bottom first. The
//!   overlay and the cursor follow, each as its own range of the draw list. The cursor's
//!   pixels are saved before it is drawn, so a capture can leave it out (see `Vulkan::capture`).
//! - **What is skipped**: a layer with a [`Model`](gnoblin_render_frame::frame::Model) belongs to
//!   the depth pass, which this renderer does not have, so it is counted and left out; a
//!   surface whose texture could not be made is left out; a layer that misses the rectangle
//!   is not drawn into it.
//!
//! # The uniform block and the quad
//!
//! Each draw's 112-byte block is packed by the same code the GLES renderer uses
//! ([`Uniforms::pack`]), so the two cannot disagree about an offset. The block sits at a
//! 256-byte stride, which is the largest alignment Vulkan allows a dynamic uniform offset
//! to demand. The shared vertex stage takes one instance of 22 floats per quad: the
//! rectangle and the viewport, three columns of an optional projection and its parameters.
//! A flat quad leaves the projection empty and its flag clear.

use std::collections::{BTreeMap, BTreeSet};

use gnoblin_render::{Border, Effects, Pass, ShaderKey, Shadow};
use gnoblin_types::{Color, Rect, RectF, Scale, Size};
use smithay::utils::{Physical, Rectangle};

use super::blur::{BlurPicture, BlurState, Glass};
use super::pipeline::{INSTANCE_FLOATS, UNIFORM_BYTES};
use super::spatial::{self, DepthClass, DrawVariant, Placed, plan_models};
use gnoblin_render_frame::effect::{
    self, BorderRing, InsetShadow, MAX_RADIUS, OuterShadow, casts_inset, casts_outer, grade_of,
};
use gnoblin_render_frame::frame::{Layer, OutputFrame, Overlay, Surface, SurfaceSource};
use gnoblin_render_frame::geometry::{TextureMap, physical_rect};
use gnoblin_render_frame::grade::{self, Grade};
use gnoblin_render_frame::shader::uniforms::{ProgramBlock, Uniforms, UserBlock};

/// The distance between two draws' uniform blocks, in bytes.
pub(super) const UNIFORM_STRIDE: usize = 256;

/// Which pass a draw uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PassKind {
    /// A rectangle of one colour.
    Solid,
    /// A texture.
    Surface,
    /// A drop shadow.
    Shadow,
    /// An inset shadow.
    InsetShadow,
    /// A ring along a layer's edge.
    Border,
    /// A plugin's shader pass, by the key of its source.
    User(ShaderKey),
    /// One sweep of a blur, and the write that resolves it.
    Blur,
    /// A pass of a plugin's effect program: the pipeline is the pass's (`pass`), and the draw is timed under the whole
    /// program's key (`program`), which is what the frame-cost watchdog counts.
    Program { pass: ShaderKey, program: ShaderKey },
}

/// Where a draw's texture comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextureSlot {
    /// The client buffer of the layer at this index of the frame (a solid layer with a shader pass has a pixel of its colour).
    Layer(usize),
    /// The portal overlay.
    Overlay,
    /// The cursor image.
    Cursor,
    /// What a step of the layer's shader chain drew: the layer at this index, and which of its two scratch images.
    Chain(usize, usize),
    /// The backdrop of the layer at this index: what is behind it, with secure layers black.
    Backdrop(usize),
    /// The picture of a View, which the renderer drew from the scene the frame carries.
    View(u64),
    /// A layer of a View's scene: the scene's number among the ones this frame draws, and the layer's number in it.
    Scene(usize, usize),
    /// A scratch image of this frame, by the id `blur.rs` gave it: a layer's glass, group or picture, or a step of a blur.
    Image(u32),
}

impl TextureSlot {
    /// Whether the texture is sampled with the nearest texel.
    ///
    /// The overlay and the cursor are bitmaps and scale without smoothing, as they do in the
    /// other renderers, and a chain image is read one texel to a pixel; a client's surface and a
    /// backdrop are filtered.
    pub(super) fn nearest(self) -> bool {
        matches!(self, Self::Overlay | Self::Cursor | Self::Chain(..))
    }
}

/// One quad to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PlannedDraw {
    /// Which fragment stage the draw runs.
    pub kind: PassKind,
    /// The texture the draw samples, or `None` for a pass that samples none.
    pub slot: Option<TextureSlot>,
    /// The texture the draw binds at set 2: the backdrop of a shader pass that reads it, or a program pass's second input.
    pub second: Option<TextureSlot>,
    /// The damage rectangle the draw is clipped to, in the target's pixels.
    pub scissor: Rect,
    /// The draw's block, as an offset into [`FramePlan::uniforms`].
    pub uniform_offset: u32,
    /// The draw's own block (a shader pass's or a program pass's), as an offset into [`FramePlan::user`]; zero for a pass
    /// that has none.
    pub user_offset: u32,
    /// The draw's first quad, as an index into [`FramePlan::instances`].
    pub instance: u32,
    /// How many quads the draw has from `instance` on: the cells of a bent layer's quad, else one.
    pub instances: u32,
    /// How the draw takes part in the depth and stencil tests, which decides its pipeline in a pass that has them.
    pub variant: DrawVariant,
    /// The part of the target a View's eye covers, when the draw is one; `None` is the whole target.
    pub viewport: Option<Rect>,
}

/// The sizes of the textures that exist for a frame, by slot.
#[derive(Clone, Debug, Default)]
pub(super) struct TextureSizes {
    /// Dimensions in pixels of each layer's texture, `None` for a solid or a surface with no texture.
    pub layers: Vec<Option<(u32, u32)>>,
    /// Dimensions in pixels of the overlay texture, if one exists this frame.
    pub overlay: Option<(u32, u32)>,
    /// Dimensions in pixels of the cursor texture, if one exists this frame.
    pub cursor: Option<(u32, u32)>,
}

/// One shader pass of a layer: the key of its source, the numbers it reads and whether it reads the backdrop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ShaderUse {
    pub key: ShaderKey,
    pub params: [f32; 8],
    pub backdrop: bool,
}

/// The shader passes a frame draws: for each layer of the frame the passes whose pipeline exists and whose images were made,
/// in effect order.
///
/// A layer with none is drawn as its kind says. The plan reads a layer's passes only when the layer still carries a shader
/// effect itself, which is how the black stand-in of a secure layer (it carries no effects) keeps none in a backdrop.
#[derive(Clone, Debug, Default)]
pub(super) struct Shaders {
    pub layers: Vec<Vec<ShaderUse>>,
    /// The time in seconds a pass reads as `t`.
    pub time: f32,
    /// What each layer with a blur or a program draws from: the images the frame's earlier passes made of it. A layer with
    /// none is drawn as its kind says.
    pub blurs: BTreeMap<usize, BlurState>,
    /// The layers whose program has a pipeline for every pass this frame: only those are drawn with it.
    pub programs: BTreeSet<usize>,
}

impl Shaders {
    /// The passes drawn for the layer at `index`, none when it has none.
    pub(super) fn of(&self, index: usize) -> &[ShaderUse] {
        self.layers.get(index).map_or(&[], Vec::as_slice)
    }
}

/// Whether an effect chain has a shader pass.
pub(super) fn has_shader(effects: &Effects) -> bool {
    effects.passes().iter().any(|pass| matches!(pass, Pass::Shader(_)))
}

/// Everything the renderer records for a frame.
#[derive(Clone, Debug, Default)]
pub(super) struct FramePlan {
    /// The damage in the target's pixels: clipped to the output and disjoint.
    pub damage: Vec<Rect>,
    /// Every draw, layers first, then the overlay, then the cursor.
    pub draws: Vec<PlannedDraw>,
    /// The draws before this index are layers.
    pub layers_end: usize,
    /// The draws from `layers_end` to this index are the overlay, the rest the cursor.
    pub overlay_end: usize,
    /// The cursor's rectangle on the output, when it is drawn at all.
    pub cursor_visible: Option<Rect>,
    /// The parts of the cursor's rectangle this frame repaints, to be saved first.
    pub cursor_under: Vec<Rect>,
    /// The draws' uniform blocks, [`UNIFORM_STRIDE`] bytes apart.
    pub uniforms: Vec<u8>,
    /// The shader passes' own blocks, [`UNIFORM_STRIDE`] bytes apart.
    pub user: Vec<u8>,
    /// The quads, [`INSTANCE_FLOATS`] floats each.
    pub instances: Vec<f32>,
    /// The draws from `layers_end` to this index are the layers a matrix places (3D layers), drawn in a pass with a depth buffer.
    pub models_end: usize,
}

impl FramePlan {
    /// Moves the draws' offsets to where this plan's buffers will sit after those of `batch`, and appends them to it.
    ///
    /// Every plan of a frame (the frame itself, the backdrops and the chain images) is recorded into one command buffer, which
    /// reads one uniform buffer, one shader-block buffer and one instance buffer, so the plans' buffers are joined.
    pub(super) fn append_to(mut self, batch: &mut DrawBatch) -> Self {
        let (uniforms, user, instances) = (
            batch.uniforms.len(),
            batch.user.len(),
            batch.instances.len() / INSTANCE_FLOATS,
        );
        for draw in &mut self.draws {
            draw.uniform_offset += uniforms as u32;
            if matches!(draw.kind, PassKind::User(_) | PassKind::Program { .. }) {
                draw.user_offset += user as u32;
            }
            draw.instance += instances as u32;
        }
        batch.uniforms.extend_from_slice(&self.uniforms);
        batch.user.extend_from_slice(&self.user);
        batch.instances.extend_from_slice(&self.instances);
        self.uniforms.clear();
        self.user.clear();
        self.instances.clear();
        self
    }
}

/// The buffers every plan of one frame is joined into: see [`FramePlan::append_to`].
#[derive(Clone, Debug, Default)]
pub(super) struct DrawBatch {
    pub uniforms: Vec<u8>,
    pub user: Vec<u8>,
    pub instances: Vec<f32>,
}

/// What a plan draws into: a part of the output, shown at the target's origin.
#[derive(Clone, Copy, Debug)]
pub(super) struct PlanTarget {
    /// The output's pixel that is the target's top-left.
    pub origin: (i32, i32),
    /// The target's size in pixels.
    pub size: Size,
}

impl PlanTarget {
    /// The whole output.
    pub(super) fn whole(physical: Size) -> Self {
        Self {
            origin: (0, 0),
            size: physical,
        }
    }
}

/// Plans `frame` for an output of `physical` pixels.
pub(super) fn plan(
    frame: &OutputFrame,
    scale: Scale,
    physical: Size,
    sizes: &TextureSizes,
    shaders: &Shaders,
) -> FramePlan {
    plan_into(frame, scale, physical, PlanTarget::whole(physical), sizes, shaders)
}

/// Plans `frame` into a target that shows the part of the output at `target`: a backdrop, which is the layers below one
/// layer drawn over that layer's rectangle.
pub(super) fn plan_into(
    frame: &OutputFrame,
    scale: Scale,
    physical: Size,
    target: PlanTarget,
    sizes: &TextureSizes,
    shaders: &Shaders,
) -> FramePlan {
    let damage = damage_of(frame, scale, physical);
    plan_into_damage(frame, scale, physical, target, sizes, shaders, damage)
}

/// [`plan_into`] with the damage given in physical pixels of the output, already clipped to it and disjoint: for a plan
/// whose region is stated in pixels and not in the frame's logical units.
pub(super) fn plan_into_damage(
    frame: &OutputFrame,
    scale: Scale,
    physical: Size,
    target: PlanTarget,
    sizes: &TextureSizes,
    shaders: &Shaders,
    damage: Vec<Rect>,
) -> FramePlan {
    let bounds = Rect::new(0, 0, physical.width, physical.height);
    let mut built = FramePlan::default();
    let mut draws = Draws::new(target);
    for damage in damage.clone() {
        for (index, layer) in frame.layers().iter().enumerate() {
            match LayerPaint::of(layer, index, scale, sizes) {
                Layered::Flat(paint) => draws.layer(&mut built, damage, shaders, sizes, index, &paint),
                // A layer with a model is drawn by the depth pass (`spatial.rs`), after the flat ones.
                Layered::Model => {}
                Layered::Absent => {}
            }
        }
    }
    built.layers_end = built.draws.len();
    // A backdrop is drawn in the plain pass, which has no depth: only the output's own frame places layers.
    if target.origin == (0, 0) && target.size == physical {
        plan_models(frame, scale, physical, sizes, &damage, &mut draws, &mut built);
    }
    built.models_end = built.draws.len();
    let overlay = overlay_of(frame)
        .zip(sizes.overlay)
        .map(|(overlay, _)| to_rect(physical_rect(overlay.dst(), scale)));
    if let Some(quad) = overlay {
        bitmap(&mut built, &mut draws, &damage, TextureSlot::Overlay, quad);
    }
    built.overlay_end = built.draws.len();
    let cursor = frame
        .cursor()
        .zip(sizes.cursor)
        .map(|(cursor, _)| to_rect(physical_rect(cursor.dst(), scale)));
    built.cursor_visible = cursor.and_then(|quad| quad.intersection(bounds));
    if let Some(quad) = cursor {
        bitmap(&mut built, &mut draws, &damage, TextureSlot::Cursor, quad);
    }
    built.damage = damage.iter().map(|rect| draws.shift(*rect)).collect();
    built
}

/// One quad of an image's own plan, in the image's pixels: a blur sweep, a draw that resolves one, or a program pass.
#[derive(Clone, Copy, Debug)]
pub(super) struct QuadDraw {
    pub kind: PassKind,
    pub slot: Option<TextureSlot>,
    /// What the draw binds at set 2: a program pass's second input.
    pub second: Option<TextureSlot>,
    pub quad: Rect,
    pub uniforms: Uniforms,
    /// A program pass's own block.
    pub block: Option<ProgramBlock>,
}

impl QuadDraw {
    /// A draw of one of the renderer's own passes: no second input and no block of its own.
    pub(super) fn plain(kind: PassKind, slot: Option<TextureSlot>, quad: Rect, uniforms: Uniforms) -> Self {
        Self {
            kind,
            slot,
            second: None,
            quad,
            uniforms,
            block: None,
        }
    }
}

/// The plan of an image whose pixels are all drawn by `quads`, which lie in the image's own pixels: the image is cleared and
/// every draw is clipped to it.
pub(super) fn image_plan(size: Size, quads: &[QuadDraw]) -> FramePlan {
    let area = Rect::new(0, 0, size.width, size.height);
    let mut built = FramePlan::default();
    let mut draws = Draws::new(PlanTarget { origin: (0, 0), size });
    for quad in quads {
        draws.push_quad(&mut built, area, quad);
    }
    built.layers_end = built.draws.len();
    built.overlay_end = built.draws.len();
    built.damage = vec![area];
    built
}

/// What a layer's blur draws of it: the pieces it is made of, in an image of `image` pixels of the output, that a layer's
/// group or picture draws before the effect is composed. `lead` are the draws that come first (a glass), and `kind` says
/// which pieces follow.
#[allow(clippy::too_many_arguments)]
pub(super) fn plan_pieces(
    layer: &Layer,
    index: usize,
    scale: Scale,
    sizes: &TextureSizes,
    shaders: &Shaders,
    image: Rect,
    kind: Pieces,
    lead: &[QuadDraw],
) -> FramePlan {
    let target = PlanTarget {
        origin: (image.x, image.y),
        size: Size::new(image.width, image.height),
    };
    let mut built = FramePlan::default();
    let mut draws = Draws::new(target);
    for quad in lead {
        draws.push_quad(&mut built, image, quad);
    }
    if let Layered::Flat(paint) = LayerPaint::of(layer, index, scale, sizes) {
        // The layer's own pieces carry no opacity: the group or the picture is faded as one. A picture also leaves the tint
        // and the grade to its composition, which treats it as one picture.
        let mut parts = EffectParts {
            opacity: 1.0,
            ..paint.parts
        };
        if kind == Pieces::Picture {
            parts.tint = Color::WHITE;
            parts.grade = Grade::IDENTITY;
        }
        let paint = LayerPaint { parts, ..paint };
        if kind == Pieces::Picture {
            draws.shadows(&mut built, image, &paint.parts);
        }
        if kind != Pieces::Glass {
            draws.fills(&mut built, image, &paint.parts);
            draws.content(&mut built, image, shaders, sizes, index, &paint);
        }
        if kind == Pieces::Picture {
            draws.borders(&mut built, image, &paint.parts);
        }
    }
    built.layers_end = built.draws.len();
    built.overlay_end = built.draws.len();
    built.damage = vec![draws.shift(image)];
    built
}

/// Which of a layer's pieces an image of its own holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pieces {
    /// Only what the leading draws put there: the glass of a layer whose pieces are in a picture.
    Glass,
    /// The background, the inset shadows and the layer's own pixels: what is faded with the glass as one group.
    Group,
    /// Everything the layer paints, which a filter blurs and grades as one picture.
    Picture,
}

/// Whether an effect chain has a filter that blurs or a program: what draws through `blur.rs`'s images.
pub(super) fn has_blur(effects: &Effects) -> bool {
    effects.passes().iter().any(|pass| match pass {
        Pass::Filter(filter) => filter.blur > 0.0,
        Pass::Program(_) => true,
        _ => false,
    })
}

/// The plan of a program's `content` input: the layer's own pixels (its texture, or its colour for a solid) in an image of
/// `area` of the output, transparent around the layer. No tint, opacity, grade or corner: those are the layer's, drawn
/// later over the glass.
pub(super) fn plan_content(layer: &Layer, index: usize, scale: Scale, sizes: &TextureSizes, area: Rect) -> FramePlan {
    let mut built = FramePlan::default();
    let mut draws = Draws::new(PlanTarget {
        origin: (area.x, area.y),
        size: Size::new(area.width, area.height),
    });
    if let Layered::Flat(paint) = LayerPaint::of(layer, index, scale, sizes) {
        let quad = paint.parts.quad;
        match paint.content {
            LayerContent::Solid(colour) => {
                let uniforms = Uniforms::solid(quad, colour, Color::WHITE, 1.0);
                draws.push(&mut built, PassKind::Solid, None, area, quad, &uniforms);
            }
            LayerContent::Surface(src, slot) => {
                let uniforms = Uniforms::surface(quad, src, Color::WHITE, 1.0, 0.0);
                draws.push(&mut built, PassKind::Surface, Some(slot), area, quad, &uniforms);
            }
        }
    }
    built.layers_end = built.draws.len();
    built.overlay_end = built.draws.len();
    built.damage = vec![draws.shift(area)];
    built
}

/// What a flat layer is made of, for the draw of its own pixels.
#[derive(Clone, Copy, Debug)]
enum LayerContent {
    /// One colour, straight.
    Solid(Color),
    /// A texture (its slot), by the crop that maps the layer onto it.
    Surface(TextureMap, TextureSlot),
}

/// A flat layer as the draws of its parts read it.
struct LayerPaint<'a> {
    parts: EffectParts<'a>,
    content: LayerContent,
}

/// What [`LayerPaint::of`] finds in a layer.
enum Layered<'a> {
    Flat(LayerPaint<'a>),
    /// A layer with a 3D model, which belongs to a depth pass this renderer does not have.
    Model,
    /// A layer with nothing to draw: no pixels, no texture, or the overlay.
    Absent,
}

impl<'a> LayerPaint<'a> {
    fn of(layer: &'a Layer, index: usize, scale: Scale, sizes: &TextureSizes) -> Layered<'a> {
        if spatial::layer_model(layer).is_some() {
            return Layered::Model;
        }
        Self::drawn(layer, index, scale, sizes)
    }

    /// The layer's paint on its own plane, whether or not a matrix places that plane.
    fn drawn(layer: &'a Layer, index: usize, scale: Scale, sizes: &TextureSizes) -> Layered<'a> {
        let texture = match layer {
            Layer::Surface(surface) => match sizes.layers.get(index) {
                Some(Some(size)) => Some((slot_of(surface, index), *size)),
                _ => return Layered::Absent,
            },
            Layer::Solid(_) | Layer::Overlay(_) => None,
        };
        Self::textured(layer, scale, texture)
    }

    /// The layer's paint on its own plane, a surface's pixels sampled from `texture` (its slot and size in pixels); a
    /// surface with no texture has none.
    fn textured(layer: &'a Layer, scale: Scale, texture: Option<(TextureSlot, (u32, u32))>) -> Layered<'a> {
        match layer {
            Layer::Solid(solid) => {
                let quad = to_rect(physical_rect(solid.dst, scale));
                if quad.is_empty() {
                    return Layered::Absent;
                }
                Layered::Flat(Self {
                    parts: EffectParts::new(
                        quad,
                        solid.corner_radius,
                        solid.silhouette,
                        &solid.effects,
                        solid.tint,
                        1.0,
                        scale,
                    ),
                    content: LayerContent::Solid(solid.colour),
                })
            }
            Layer::Surface(surface) => {
                let Some((slot, size)) = texture else {
                    return Layered::Absent;
                };
                let quad = to_rect(physical_rect(surface.dst, scale));
                if quad.is_empty() {
                    return Layered::Absent;
                }
                Layered::Flat(Self {
                    parts: EffectParts::new(
                        quad,
                        surface.corner_radius,
                        surface.silhouette,
                        &surface.effects,
                        surface.tint,
                        surface.opacity,
                        scale,
                    ),
                    content: LayerContent::Surface(texture_mapping(surface, size), slot),
                })
            }
            Layer::Overlay(_) => Layered::Absent,
        }
    }
}

/// The shader passes a layer draws: those of `shaders`, when the layer still has a shader effect and its texture exists.
fn shader_passes<'a>(shaders: &'a Shaders, index: usize, effects: &Effects, sizes: &TextureSizes) -> &'a [ShaderUse] {
    if has_shader(effects) && sizes.layers.get(index).is_some_and(Option::is_some) {
        shaders.of(index)
    } else {
        &[]
    }
}

/// One step of a layer's shader chain: a scratch image the pass draws the layer into.
#[derive(Clone, Debug)]
pub(super) struct ChainStep {
    /// Which of the layer's two scratch images the step draws into.
    pub into: usize,
    /// The step's draw, over the whole image.
    pub plan: FramePlan,
}

/// The scratch images of a layer that has more than one shader pass, drawn in order before the frames that use the layer.
///
/// Pass `k` reads the layer's own pixels (`k = 0`) or what pass `k - 1` drew, and draws the whole layer rectangle into an
/// image of its size, with the layer's tint and opacity left out and its corners square: those are the last pass's. The last
/// pass is the layer's draw in the frame, which reads the last image. Two images alternate, so a pass never reads what it draws.
pub(super) fn chain(
    layer: &Layer,
    index: usize,
    scale: Scale,
    sizes: &TextureSizes,
    shaders: &Shaders,
) -> Vec<ChainStep> {
    let passes = shaders.of(index);
    let (dst, src) = match layer {
        Layer::Solid(solid) => (solid.dst, TextureMap::WHOLE),
        Layer::Surface(surface) => {
            let Some(Some(size)) = sizes.layers.get(index) else {
                return Vec::new();
            };
            (surface.dst, texture_mapping(surface, *size))
        }
        Layer::Overlay(_) => return Vec::new(),
    };
    let quad = to_rect(physical_rect(dst, scale));
    let image = PlanTarget {
        origin: (quad.x, quad.y),
        size: Size::new(quad.width, quad.height),
    };
    let mut steps = Vec::new();
    for (step, pass) in passes.iter().enumerate().take(passes.len().saturating_sub(1)) {
        let mut built = FramePlan::default();
        let mut draws = Draws::new(image);
        let slot = if step == 0 {
            TextureSlot::Layer(index)
        } else {
            TextureSlot::Chain(index, (step - 1) % 2)
        };
        let uniforms = Uniforms::surface(
            quad,
            if step == 0 { src } else { TextureMap::WHOLE },
            Color::WHITE,
            1.0,
            0.0,
        );
        draws.push_user(&mut built, pass, shaders.time, slot, index, quad, quad, &uniforms);
        built.damage = vec![draws.shift(quad)];
        built.layers_end = built.draws.len();
        built.overlay_end = built.draws.len();
        steps.push(ChainStep {
            into: step % 2,
            plan: built,
        });
    }
    steps
}

/// The frame's damage in physical pixels: clipped to the output and disjoint.
///
/// A frame whose damage is all outside the output has none, and draws nothing.
pub(super) fn damage_of(frame: &OutputFrame, scale: Scale, physical: Size) -> Vec<Rect> {
    let bounds = Rect::new(0, 0, physical.width, physical.height);
    let clipped: Vec<Rect> = frame
        .damage()
        .iter()
        .filter_map(|rect| to_rect(physical_rect(*rect, scale)).intersection(bounds))
        .collect();
    disjoint(&clipped)
}

/// The frame's overlay, which is its last layer when it has one. The plan draws it after the
/// layers and before the cursor.
pub(super) fn overlay_of(frame: &OutputFrame) -> Option<&Overlay> {
    frame.layers().iter().find_map(|layer| match layer {
        Layer::Overlay(overlay) => Some(overlay),
        _ => None,
    })
}

/// Plans a bitmap drawn whole at `quad` over every damage rectangle it touches, and notes
/// which parts of it are repainted.
fn bitmap(built: &mut FramePlan, draws: &mut Draws, damage: &[Rect], slot: TextureSlot, quad: Rect) {
    if quad.is_empty() {
        return;
    }
    let uniforms = Uniforms::surface(quad, [0.0, 0.0, 1.0, 1.0], Color::WHITE, 1.0, 0.0);
    for damage in damage {
        let Some(part) = damage.intersection(quad) else {
            continue;
        };
        if matches!(slot, TextureSlot::Cursor) {
            built.cursor_under.push(part);
        }
        draws.push(built, PassKind::Surface, Some(slot), *damage, quad, &uniforms);
    }
}

/// The buffers the draws are packed into.
pub(super) struct Draws {
    target: PlanTarget,
    viewport: [f32; 2],
    block: Vec<u8>,
    /// How the quad being appended is placed, when a matrix does it.
    placed: Option<Placed>,
    /// The plane of the 3D layer being drawn: every quad appended while it is set lies on it, against the layer's quad.
    plane: Option<Plane>,
    /// The mesh of the bent layer being drawn: every quad appended while it is set is drawn as its cells.
    bend: Option<Bend>,
}

/// A 3D layer's plane: how the layer's own quad, `anchor` (in the output's pixels), is placed.
#[derive(Clone, Copy, Debug)]
pub(super) struct Plane {
    pub placed: Placed,
    pub anchor: Rect,
}

impl Plane {
    /// The placement of `quad`, a rectangle of the plane in the same pixels as the anchor: the anchor's clip columns moved
    /// and stretched from the anchor's unit square to where `quad` lies against it (as the GLES `columns_for` does).
    fn place(&self, quad: Rect, anchor: Rect) -> Placed {
        if anchor.width == 0 || anchor.height == 0 {
            return self.placed;
        }
        let [c0, c1, c3] = self.placed.columns;
        let (aw, ah) = (anchor.width as f32, anchor.height as f32);
        let (sx, sy) = (quad.width as f32 / aw, quad.height as f32 / ah);
        let (ox, oy) = ((quad.x - anchor.x) as f32 / aw, (quad.y - anchor.y) as f32 / ah);
        let mut columns = [[0.0f32; 4]; 3];
        for row in 0..4 {
            columns[0][row] = c0[row] * sx;
            columns[1][row] = c1[row] * sy;
            columns[2][row] = c3[row] + c0[row] * ox + c1[row] * oy;
        }
        Placed { columns, ..self.placed }
    }
}

/// A bent layer's mesh, over the layer's own quad in the output's pixels; `scale` physical pixels to a logical one.
#[derive(Clone, Debug)]
struct Bend {
    mesh: gnoblin_render::Mesh,
    layer: Rect,
    scale: f32,
}

impl Draws {
    pub(super) fn new(target: PlanTarget) -> Self {
        Self {
            target,
            viewport: [target.size.width as f32, target.size.height as f32],
            block: Vec::with_capacity(UNIFORM_BYTES),
            placed: None,
            plane: None,
            bend: None,
        }
    }

    /// Draws what follows through the mesh of the layer whose parts are `parts`, when it has one.
    fn bend_by(&mut self, parts: &EffectParts<'_>) {
        self.bend = parts.effects.mesh().map(|mesh| Bend {
            mesh: mesh.clone(),
            layer: parts.quad,
            scale: parts.factor,
        });
    }

    /// Whether `quad`, drawn as what follows is drawn, can touch `damage`: a bent quad reaches as far as its mesh moves it,
    /// and a quad on a 3D layer's plane is not where it lands on the output, so it is always drawn (the scissor clips it).
    fn reaches(&self, quad: Rect, damage: Rect) -> bool {
        if self.plane.is_some() {
            return true;
        }
        let quad = match &self.bend {
            Some(bend) => {
                let reach = bend.mesh.reach();
                let grow = |pixels: f64| (pixels * f64::from(bend.scale)).ceil() as i32;
                let (left, top) = (grow(reach.left), grow(reach.top));
                Rect::new(
                    quad.x - left,
                    quad.y - top,
                    quad.width + (left + grow(reach.right)).max(0) as u32,
                    quad.height + (top + grow(reach.bottom)).max(0) as u32,
                )
            }
            None => quad,
        };
        quad.intersects(damage)
    }

    /// A rectangle of the output in the target's own pixels.
    fn shift(&self, rect: Rect) -> Rect {
        Rect::new(
            rect.x - self.target.origin.0,
            rect.y - self.target.origin.1,
            rect.width,
            rect.height,
        )
    }

    /// Appends one draw: its uniform block, its quad and the record that names them.
    fn push(
        &mut self,
        built: &mut FramePlan,
        kind: PassKind,
        slot: Option<TextureSlot>,
        scissor: Rect,
        quad: Rect,
        uniforms: &Uniforms,
    ) {
        self.append(built, kind, slot, None, None, scissor, quad, uniforms);
    }

    /// Appends one quad of an image's plan, clipped to `scissor`: its second input and its program block, when it has them.
    fn push_quad(&mut self, built: &mut FramePlan, scissor: Rect, draw: &QuadDraw) {
        let mut block = Vec::new();
        if let Some(program) = &draw.block {
            program.pack(&mut block);
        }
        self.append(
            built,
            draw.kind,
            draw.slot,
            draw.second,
            draw.block.is_some().then_some(block.as_slice()),
            scissor,
            draw.quad,
            &draw.uniforms,
        );
    }

    /// Appends one quad that a matrix places: a layer or clip of a View's picture.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_placed(
        &mut self,
        built: &mut FramePlan,
        kind: PassKind,
        slot: Option<TextureSlot>,
        scissor: Rect,
        quad: Rect,
        uniforms: &Uniforms,
        placed: Placed,
    ) {
        self.placed = Some(placed);
        self.append(built, kind, slot, None, None, scissor, quad, uniforms);
    }

    /// Appends a layer's last shader pass, which reads the layer itself, or the last image of its chain.
    fn push_shader(
        &mut self,
        built: &mut FramePlan,
        shaders: &Shaders,
        index: usize,
        scissor: Rect,
        quad: Rect,
        uniforms: &Uniforms,
    ) {
        let passes = shaders.of(index);
        let Some(last) = passes.last() else { return };
        let mut uniforms = *uniforms;
        let slot = if passes.len() == 1 {
            TextureSlot::Layer(index)
        } else {
            // The chain's images are the size of the quad and are read whole.
            uniforms.src = TextureMap::WHOLE.src;
            uniforms.swap = false;
            TextureSlot::Chain(index, (passes.len() - 2) % 2)
        };
        self.push_user(built, last, shaders.time, slot, index, scissor, quad, &uniforms);
    }

    /// Appends one draw of a shader pass.
    #[allow(clippy::too_many_arguments)]
    fn push_user(
        &mut self,
        built: &mut FramePlan,
        pass: &ShaderUse,
        time: f32,
        slot: TextureSlot,
        index: usize,
        scissor: Rect,
        quad: Rect,
        uniforms: &Uniforms,
    ) {
        let mut user = Vec::new();
        UserBlock::new(pass.params, time).pack(&mut user);
        self.append(
            built,
            PassKind::User(pass.key),
            Some(slot),
            pass.backdrop.then_some(TextureSlot::Backdrop(index)),
            Some(&user),
            scissor,
            quad,
            uniforms,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn append(
        &mut self,
        built: &mut FramePlan,
        kind: PassKind,
        slot: Option<TextureSlot>,
        second: Option<TextureSlot>,
        user: Option<&[u8]>,
        scissor: Rect,
        quad: Rect,
        uniforms: &Uniforms,
    ) {
        let (scissor, quad) = (self.shift(scissor), self.shift(quad));
        uniforms.pack(&mut self.block);
        let offset = built.draws.len() * UNIFORM_STRIDE;
        built.uniforms.resize(offset + UNIFORM_STRIDE, 0);
        built.uniforms[offset..offset + self.block.len()].copy_from_slice(&self.block);
        // A draw with no block of its own points the second binding at the first one, which is always inside the buffer.
        let user_offset = match user {
            Some(block) => {
                let at = built.user.len();
                built.user.resize(at + UNIFORM_STRIDE, 0);
                built.user[at..at + block.len()].copy_from_slice(block);
                at
            }
            None => 0,
        };
        let placed = self
            .placed
            .take()
            .or_else(|| self.plane.map(|plane| plane.place(quad, self.shift(plane.anchor))));
        let cells = match &self.bend {
            Some(bend) => gnoblin_render_frame::mesh::cells(&bend.mesh, self.shift(bend.layer), quad, bend.scale),
            None => vec![gnoblin_render_frame::mesh::Cell::WHOLE],
        };
        let instance = built.instances.len() / INSTANCE_FLOATS;
        // The projection's columns and parameters stay zero for a flat quad.
        let projection = match placed {
            Some(placed) => {
                let [column0, column1, column3] = placed.columns;
                [column0, column1, column3, [1.0, placed.depth, 0.0, 0.0]].concat()
            }
            None => vec![0.0; 16],
        };
        // One instance per cell of the quad (`quad.wgsl` moves each cell's corners); an unbent quad is one whole cell.
        for cell in &cells {
            built.instances.extend_from_slice(&[
                quad.x as f32,
                quad.y as f32,
                quad.width as f32,
                quad.height as f32,
                self.viewport[0],
                self.viewport[1],
            ]);
            built.instances.extend_from_slice(&projection);
            built.instances.extend_from_slice(&cell.floats());
        }
        built.draws.push(PlannedDraw {
            kind,
            slot,
            second,
            scissor,
            uniform_offset: offset as u32,
            user_offset: user_offset as u32,
            instance: instance as u32,
            instances: cells.len() as u32,
            variant: placed.map(|placed| placed.variant).unwrap_or_default(),
            viewport: placed.and_then(|placed| placed.viewport),
        });
    }
}

/// One flat layer's geometry and paint, in physical pixels, as its effects read it.
#[derive(Clone, Copy)]
struct EffectParts<'a> {
    /// The rectangle the layer covers.
    quad: Rect,
    /// The corner radius.
    radius: f32,
    /// The shape the radius rounds, a shadow that follows the frame and a border run along: the silhouette, else `quad`.
    shape: Rect,
    /// The silhouette the layer's own pixels are rounded to, when it has one and the corners are round.
    rounded_to: Option<Rect>,
    effects: &'a Effects,
    tint: Color,
    /// The layer's own opacity, which each draw of its effects carries.
    opacity: f32,
    /// The layer's filter grade, identity when it has none ([`effect::grade_of`]).
    grade: Grade,
    /// Physical pixels to a logical one.
    factor: f32,
}

impl<'a> EffectParts<'a> {
    fn new(
        quad: Rect,
        corner_radius: f32,
        silhouette: Option<Rect>,
        effects: &'a Effects,
        tint: Color,
        opacity: f32,
        scale: Scale,
    ) -> Self {
        let factor = scale.as_f64() as f32;
        let silhouette = silhouette
            .filter(|shape| !shape.is_empty())
            .map(|shape| to_rect(physical_rect(shape, scale)));
        Self {
            quad,
            radius: (corner_radius * factor).clamp(0.0, MAX_RADIUS),
            shape: silhouette.unwrap_or(quad),
            rounded_to: silhouette.filter(|_| corner_radius > 0.0),
            effects,
            tint,
            opacity,
            grade: effect::grade_of(&effect::filter_of(effects)),
            factor,
        }
    }
}

/// `colour` multiplied by `tint`, channel by channel, alpha included, as the solid pass does.
fn tinted(colour: Color, tint: Color) -> Color {
    Color::new(
        colour.r * tint.r,
        colour.g * tint.g,
        colour.b * tint.b,
        colour.a * tint.a,
    )
}

/// The draws of a layer's effects around its own pixels, in the paint order of the design: outer shadows, then (below its
/// content) the background and the inset shadows, and (above it) the borders. Within a kind, list order is paint order.
impl Draws {
    /// One layer, in every damage rectangle it reaches: its effects and its own pixels, in the order of the design.
    ///
    /// A layer with a blur has its images: the glass and the layer's group, or its picture, which earlier passes of the frame
    /// drew (`blur.rs`). The group holds the glass, the background, the inset shadows and the layer's pixels, and is composed
    /// here with the layer's opacity and corner clip; the shadows and the borders are drawn on the frame around it. A
    /// layer with a filter that blurs has all of its pieces in a picture, which is composed here with the layer's tint,
    /// opacity and grade, and that picture is not clipped to the corners.
    fn layer(
        &mut self,
        built: &mut FramePlan,
        damage: Rect,
        shaders: &Shaders,
        sizes: &TextureSizes,
        index: usize,
        paint: &LayerPaint<'_>,
    ) {
        let parts = &paint.parts;
        // Every quad of a bent layer is drawn through its mesh. Its group holds the layer flat and is bent once as it is
        // composed, its glass, pixels and corners together; the picture a filter blurred is composed unbent (as on GLES).
        self.bend_by(parts);
        // A layer that was drawn from a stand-in (a secure layer's black, in a backdrop) has none of its effects, so it has none of
        // its images either.
        let blurs = shaders.blurs.get(&index).filter(|_| has_blur(parts.effects));
        let state = match blurs {
            None | Some(BlurState::Unavailable) => {
                self.shadows(built, damage, parts);
                self.fills(built, damage, parts);
                self.content(built, damage, shaders, sizes, index, paint);
                self.borders(built, damage, parts);
                self.bend = None;
                return;
            }
            Some(state) => state,
        };
        if !state.has_picture() {
            self.shadows(built, damage, parts);
        }
        if let BlurState::Drawn { glass, picture } = state {
            if let Some(glass) = glass {
                self.glass(built, damage, parts, glass);
            }
            if let Some(picture) = picture {
                let bend = self.bend.take();
                self.picture(built, damage, parts, picture);
                self.bend = bend;
            }
        }
        if !state.has_picture() {
            self.borders(built, damage, parts);
        }
        self.bend = None;
    }

    /// One layer a matrix places, in the damage rectangle `scissor`: what lies on its plane (its shadows, backgrounds, inset
    /// shadows, own pixels and borders), each quad placed on the plane against the layer's quad and bent by the layer's
    /// mesh. Only the layer's own pixels take part in the depth test as `placed` says; what lies around them is tested
    /// like a transparent layer and writes no depth, so a shadow drawn first does not hide the pixels on the same plane. A
    /// filter, a shader and a program work on pictures of the flat output and are left out (the composer names them in the
    /// node's `skipped` list).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn placed_layer(
        &mut self,
        built: &mut FramePlan,
        scissor: Rect,
        layer: &Layer,
        index: usize,
        scale: Scale,
        sizes: &TextureSizes,
        placed: Placed,
    ) {
        if let Layered::Flat(paint) = LayerPaint::drawn(layer, index, scale, sizes) {
            self.placed_paint(built, scissor, paint, placed);
        }
    }

    /// A layer of a View's scene a matrix places, as [`Draws::placed_layer`] draws a layer of the output: a surface's
    /// pixels are sampled from `texture` (its slot and size), and its parts are drawn in the picture's pixels, `scale` to the
    /// scene's logical pixel.
    pub(super) fn placed_scene_layer(
        &mut self,
        built: &mut FramePlan,
        scissor: Rect,
        layer: &Layer,
        texture: Option<(TextureSlot, (u32, u32))>,
        placed: Placed,
        scale: Scale,
    ) {
        if let Layered::Flat(paint) = LayerPaint::textured(layer, scale, texture) {
            self.placed_paint(built, scissor, paint, placed);
        }
    }

    /// The parts of a layer's `paint` on its plane, the shadows, backgrounds and borders tested like a transparent layer.
    fn placed_paint(&mut self, built: &mut FramePlan, scissor: Rect, paint: LayerPaint<'_>, placed: Placed) {
        let parts = EffectParts {
            grade: Grade::IDENTITY,
            ..paint.parts
        };
        let paint = LayerPaint { parts, ..paint };
        let parts = &paint.parts;
        let around = Placed {
            variant: DrawVariant {
                class: match placed.variant.class {
                    DepthClass::Opaque => DepthClass::Transparent,
                    class => class,
                },
                ..placed.variant
            },
            ..placed
        };
        let plane = |placed| Plane {
            placed,
            anchor: parts.quad,
        };
        self.bend_by(parts);
        self.plane = Some(plane(around));
        self.shadows(built, scissor, parts);
        self.fills(built, scissor, parts);
        self.plane = Some(plane(placed));
        // No shader pass is drawn on a plane, so the content needs neither the frame's texture sizes nor a layer's index.
        self.content(built, scissor, &Shaders::default(), &TextureSizes::default(), 0, &paint);
        self.plane = Some(plane(around));
        self.borders(built, scissor, parts);
        self.plane = None;
        self.bend = None;
    }

    /// The outer shadows, behind the layer.
    fn shadows(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>) {
        for pass in parts.effects.passes() {
            if let Pass::Shadow(shadow) = pass
                && casts_outer(shadow)
            {
                self.shadow(built, damage, parts, shadow);
            }
        }
    }

    /// The effects under the layer's own pixels and over its glass: the backgrounds, then the inset shadows.
    fn fills(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>) {
        for pass in parts.effects.passes() {
            if let Pass::Background { color } = pass {
                self.background(built, damage, parts, *color);
            }
        }
        for pass in parts.effects.passes() {
            if let Pass::Shadow(shadow) = pass
                && casts_inset(shadow)
            {
                self.inset_shadow(built, damage, parts, shadow);
            }
        }
    }

    /// The layer's own pixels: its solid colour, its texture, or the last of its shader passes.
    fn content(
        &mut self,
        built: &mut FramePlan,
        damage: Rect,
        shaders: &Shaders,
        sizes: &TextureSizes,
        index: usize,
        paint: &LayerPaint<'_>,
    ) {
        let parts = &paint.parts;
        let quad = parts.quad;
        if !self.reaches(quad, damage) {
            return;
        }
        let passes = shader_passes(shaders, index, parts.effects, sizes);
        let mut uniforms = match paint.content {
            LayerContent::Solid(colour) if passes.is_empty() => {
                // The grade of a solid colour is done here, on the colour, as `grade::apply` does it.
                Uniforms::solid(quad, grade::apply(parts.grade, colour), parts.tint, parts.opacity)
            }
            LayerContent::Solid(_) => {
                // The shader reads the solid's colour from a pixel of it, so the draw is a textured one.
                let mut uniforms = Uniforms::surface(quad, [0.0, 0.0, 1.0, 1.0], parts.tint, parts.opacity, 0.0);
                uniforms.grade = parts.grade.to_array();
                uniforms
            }
            LayerContent::Surface(src, _) => {
                let mut uniforms = Uniforms::surface(quad, src, parts.tint, parts.opacity, 0.0);
                uniforms.grade = parts.grade.to_array();
                uniforms
            }
        };
        uniforms.corner = parts.radius;
        if let Some(shape) = parts.rounded_to {
            uniforms.round_to(shape);
        }
        if !passes.is_empty() {
            self.push_shader(built, shaders, index, damage, quad, &uniforms);
        } else if let LayerContent::Surface(_, slot) = paint.content {
            self.push(built, PassKind::Surface, Some(slot), damage, quad, &uniforms);
        } else {
            self.push(built, PassKind::Solid, None, damage, quad, &uniforms);
        }
    }

    /// The effects that sit over the layer's content.
    fn borders(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>) {
        for pass in parts.effects.passes() {
            if let Pass::Border(border) = pass {
                self.border(built, damage, parts, border);
            }
        }
    }

    /// The layer's group over the frame: the glass and what is on it, faded by the layer's opacity and clipped to its
    /// corners as one.
    fn glass(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>, glass: &Glass) {
        if !self.reaches(glass.rect, damage) {
            return;
        }
        let mut uniforms = Uniforms::surface(
            glass.rect,
            [0.0, 0.0, 1.0, 1.0],
            Color::WHITE,
            parts.opacity,
            parts.radius,
        );
        // The group's image holds the part of the layer that is on the output, so the corners are cut from the layer's
        // whole shape and not from the image's.
        uniforms.round_to(parts.rounded_to.unwrap_or(parts.quad));
        self.push(
            built,
            PassKind::Surface,
            Some(TextureSlot::Image(glass.image)),
            damage,
            glass.rect,
            &uniforms,
        );
    }

    /// The layer's picture over the frame, at the layer's tint, opacity and grade. It is not clipped to the corners.
    fn picture(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>, picture: &BlurPicture) {
        if !picture.extent.intersects(damage) {
            return;
        }
        let mut uniforms = Uniforms::surface(picture.extent, [0.0, 0.0, 1.0, 1.0], parts.tint, parts.opacity, 0.0);
        uniforms.grade = grade_of(&picture.filter).to_array();
        self.push(
            built,
            PassKind::Surface,
            Some(TextureSlot::Image(picture.image)),
            damage,
            picture.extent,
            &uniforms,
        );
    }

    /// An outer shadow: the shape moved by the offset and grown by the spread, full strength at its edge and fading
    /// outwards over the blur.
    ///
    /// The offset and the spread are whole pixels, as the GLES renderer rounds them, and the shader finds the shape by
    /// shrinking the quad by the blur it was grown by.
    fn shadow(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>, shadow: &Shadow) {
        let base = if shadow.frame { parts.shape } else { parts.quad };
        let OuterShadow { quad, blur } = OuterShadow::of(base, shadow, parts.factor);
        if quad.is_empty() || !self.reaches(quad, damage) {
            return;
        }
        let colour = grade::apply(parts.grade, shadow.color);
        let mut uniforms = Uniforms::solid(quad, colour, Color::WHITE, shadow.opacity * parts.opacity);
        uniforms.corner = parts.radius;
        uniforms.params = [blur, blur, blur, 0.0];
        self.push(built, PassKind::Shadow, None, damage, quad, &uniforms);
    }

    /// The background: one colour filling the layer, rounded like its content.
    fn background(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>, color: Color) {
        if color.a <= 0.0 || !self.reaches(parts.quad, damage) {
            return;
        }
        let mut uniforms = Uniforms::solid(parts.quad, grade::apply(parts.grade, color), parts.tint, parts.opacity);
        uniforms.corner = parts.radius;
        if let Some(shape) = parts.rounded_to {
            uniforms.round_to(shape);
        }
        self.push(built, PassKind::Solid, None, damage, parts.quad, &uniforms);
    }

    /// An inset shadow, inside the layer's shape and clipped to the layer's rectangle.
    fn inset_shadow(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>, shadow: &Shadow) {
        // On a 3D layer's plane the quad is not where it lands on the output: the damage is the scissor as it is.
        let visible = if self.plane.is_some() {
            damage
        } else {
            let Some(visible) = parts.quad.intersection(damage) else {
                return;
            };
            visible
        };
        let colour = tinted(grade::apply(parts.grade, shadow.color), parts.tint);
        let cast = InsetShadow::of(shadow, parts.factor);
        let uniforms = Uniforms::inset_shadow(
            parts.shape,
            cast.offset,
            cast.blur,
            cast.spread,
            colour,
            shadow.opacity * parts.opacity,
            parts.radius,
        );
        self.push(built, PassKind::InsetShadow, None, visible, parts.shape, &uniforms);
    }

    /// A border: the band between `offset` and `offset + width` of signed distance from the shape's edge, outside it or,
    /// for an inset one, inside it. The quad is the shape grown by how far the ring reaches, and a pixel more for the
    /// antialiased fringe.
    fn border(&mut self, built: &mut FramePlan, damage: Rect, parts: &EffectParts<'_>, border: &Border) {
        let Some(BorderRing { quad, grow, band }) = BorderRing::of(parts.shape, border, parts.factor) else {
            return;
        };
        if !self.reaches(quad, damage) {
            return;
        }
        let colour = grade::apply(parts.grade, border.color);
        let uniforms = Uniforms::border(quad, grow as f32, band, colour, parts.tint, parts.opacity, parts.radius);
        self.push(built, PassKind::Border, None, damage, quad, &uniforms);
    }
}

/// The slot a surface layer's texture is in: the picture of a View, or the texture the cache made for the layer.
pub(super) fn slot_of(surface: &Surface, index: usize) -> TextureSlot {
    match &surface.source {
        SurfaceSource::View(view) => TextureSlot::View(view.id),
        _ => TextureSlot::Layer(index),
    }
}

/// Where a flat layer paints, for the images its effects need.
#[derive(Clone, Copy, Debug)]
pub(super) struct LayerShape {
    /// The rectangle the layer covers.
    pub quad: Rect,
    /// The rectangle of everything the layer paints: its own, its shape, its outer shadows and its borders.
    pub painted: Rect,
    /// Physical pixels to a logical one.
    pub factor: f32,
}

/// The geometry of the layer at `index`, or `None` for one that is not drawn flat or has nothing to draw.
pub(super) fn layer_shape(layer: &Layer, index: usize, scale: Scale, sizes: &TextureSizes) -> Option<LayerShape> {
    let Layered::Flat(paint) = LayerPaint::of(layer, index, scale, sizes) else {
        return None;
    };
    let parts = &paint.parts;
    let painted = effect::painted(parts.quad, parts.shape, parts.effects, parts.factor);
    Some(LayerShape {
        quad: parts.quad,
        painted,
        factor: parts.factor,
    })
}

/// A logical rectangle of the frame as physical pixels of the output, by the rule every renderer shares.
pub(super) fn quad_of(rect: Rect, scale: Scale) -> Rect {
    to_rect(physical_rect(rect, scale))
}

/// A physical rectangle of the renderer's own type.
fn to_rect(rect: Rectangle<i32, Physical>) -> Rect {
    Rect::new(
        rect.loc.x,
        rect.loc.y,
        rect.size.w.max(0) as u32,
        rect.size.h.max(0) as u32,
    )
}

/// How a surface's quad maps onto its texture: the crop as origin and scale in texture coordinates, turned back by the
/// buffer's `wl_surface.set_buffer_transform` ([`TextureMap::oriented`]).
pub(super) fn texture_mapping(surface: &Surface, (width, height): (u32, u32)) -> TextureMap {
    let crop: RectF = surface.src;
    TextureMap::oriented(
        [
            crop.x as f32 / width as f32,
            crop.y as f32 / height as f32,
            crop.width as f32 / width as f32,
            crop.height as f32 / height as f32,
        ],
        surface.transform,
    )
}

/// The union of `rects` as rectangles that do not overlap.
///
/// Each rectangle keeps only the parts no earlier one covers, so the result paints exactly the
/// pixels the union does, once.
pub(super) fn disjoint(rects: &[Rect]) -> Vec<Rect> {
    let mut kept: Vec<Rect> = Vec::with_capacity(rects.len());
    for rect in rects {
        let mut pieces = vec![*rect];
        for existing in &kept {
            let mut next = Vec::with_capacity(pieces.len());
            for piece in pieces {
                subtract(piece, *existing, &mut next);
            }
            pieces = next;
        }
        kept.extend(pieces);
    }
    kept
}

/// Appends the parts of `from` that `taken` does not cover.
fn subtract(from: Rect, taken: Rect, out: &mut Vec<Rect>) {
    let Some(overlap) = from.intersection(taken) else {
        out.push(from);
        return;
    };
    let (left, top, right, bottom) = (i64::from(from.x), i64::from(from.y), from.right(), from.bottom());
    let (inner_left, inner_top) = (i64::from(overlap.x), i64::from(overlap.y));
    let (inner_right, inner_bottom) = (overlap.right(), overlap.bottom());
    for (x0, y0, x1, y1) in [
        (left, top, right, inner_top),
        (left, inner_bottom, right, bottom),
        (left, inner_top, inner_left, inner_bottom),
        (inner_right, inner_top, right, inner_bottom),
    ] {
        if x1 > x0 && y1 > y0 {
            out.push(Rect::new(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_render_frame::frame::Solid;

    fn area(rects: &[Rect]) -> u64 {
        rects.iter().map(|rect| rect.area()).sum()
    }

    #[test]
    fn overlapping_damage_becomes_disjoint_and_keeps_the_union() {
        let rects = [Rect::new(0, 0, 10, 10), Rect::new(5, 5, 10, 10), Rect::new(2, 2, 3, 3)];
        let kept = disjoint(&rects);
        // 100 + 100 - 25 overlap; the third rectangle is inside the first.
        assert_eq!(area(&kept), 175, "the union of the rectangles");
        for (index, first) in kept.iter().enumerate() {
            for second in &kept[index + 1..] {
                assert!(!first.intersects(*second), "{first:?} and {second:?} overlap");
            }
        }
    }

    #[test]
    fn disjoint_damage_is_left_alone() {
        let rects = [Rect::new(0, 0, 4, 4), Rect::new(8, 8, 4, 4)];
        assert_eq!(disjoint(&rects), rects);
    }

    fn solid_frame(damage: &[Rect], layers: &[Rect]) -> OutputFrame {
        let mut frame = OutputFrame::new();
        for rect in damage {
            frame.push_damage(*rect);
        }
        for rect in layers {
            frame.push_layer(Layer::Solid(Solid::new(*rect, Color::from_rgba8(255, 0, 0, 255))));
        }
        frame
    }

    #[test]
    fn a_layer_is_drawn_only_into_the_damage_it_touches() {
        let frame = solid_frame(
            &[Rect::new(0, 0, 8, 8), Rect::new(16, 0, 8, 8)],
            &[Rect::new(0, 0, 4, 4)],
        );
        let planned = plan(
            &frame,
            Scale::IDENTITY,
            Size::new(32, 8),
            &TextureSizes::default(),
            &Shaders::default(),
        );
        assert_eq!(planned.draws.len(), 1);
        assert_eq!(planned.draws[0].scissor, Rect::new(0, 0, 8, 8));
        assert_eq!(planned.layers_end, 1);
        assert_eq!(planned.instances.len(), INSTANCE_FLOATS);
        assert_eq!(planned.uniforms.len(), UNIFORM_STRIDE);
    }

    #[test]
    fn damage_outside_the_output_is_dropped() {
        let frame = solid_frame(&[Rect::new(100, 100, 8, 8)], &[Rect::new(100, 100, 8, 8)]);
        let planned = plan(
            &frame,
            Scale::IDENTITY,
            Size::new(32, 32),
            &TextureSizes::default(),
            &Shaders::default(),
        );
        assert!(planned.damage.is_empty() && planned.draws.is_empty());
    }

    #[test]
    fn a_scale_places_the_quad_in_physical_pixels() {
        let frame = solid_frame(&[Rect::new(0, 0, 8, 8)], &[Rect::new(1, 1, 2, 2)]);
        let planned = plan(
            &frame,
            Scale::integral(2),
            Size::new(16, 16),
            &TextureSizes::default(),
            &Shaders::default(),
        );
        assert_eq!(&planned.instances[..6], &[2.0, 2.0, 4.0, 4.0, 16.0, 16.0]);
    }

    #[test]
    fn a_layer_with_a_model_is_planned_as_a_placed_quad_after_the_flat_layers() {
        let mut frame = solid_frame(&[Rect::new(0, 0, 8, 8)], &[]);
        let mut solid = Solid::new(Rect::new(0, 0, 4, 4), Color::from_rgba8(0, 255, 0, 255));
        solid.model = Some(gnoblin_render_frame::frame::Model {
            matrix: gnoblin_render::Mat4::IDENTITY,
            opaque: true,
        });
        frame.push_layer(Layer::Solid(solid));
        let planned = plan(
            &frame,
            Scale::IDENTITY,
            Size::new(8, 8),
            &TextureSizes::default(),
            &Shaders::default(),
        );
        assert_eq!(planned.layers_end, 0, "no flat layer is drawn");
        assert_eq!(
            planned.models_end, 1,
            "the placed layer is the one draw before the overlay"
        );
        assert_eq!(
            planned.draws[0].variant.class,
            super::super::spatial::DepthClass::Opaque
        );
        assert_eq!(planned.instances[18], 1.0, "its quad is flagged as projected");
    }

    /// A frame whose one layer is a solid with `count` shader passes, and the shaders and sizes that make them drawable.
    fn shader_frame(count: usize, backdrop: bool) -> (OutputFrame, TextureSizes, Shaders) {
        let mut frame = solid_frame(&[Rect::new(0, 0, 32, 32)], &[]);
        let mut solid = Solid::new(Rect::new(8, 4, 16, 12), Color::from_rgba8(255, 0, 0, 255));
        let mut uses = Vec::new();
        for index in 0..count {
            let source = format!("fn effect() {{}} // {index}");
            let pass = gnoblin_render::ShaderPass::new(&source, &[index as f32], backdrop);
            uses.push(ShaderUse {
                key: pass.key(),
                params: pass.params_padded(),
                backdrop,
            });
            solid.effects.push(Pass::Shader(pass)).expect("a pass");
        }
        frame.push_layer(Layer::Solid(solid));
        let sizes = TextureSizes {
            layers: vec![Some((1, 1))],
            ..TextureSizes::default()
        };
        let shaders = Shaders {
            layers: vec![uses],
            time: 2.5,
            ..Shaders::default()
        };
        (frame, sizes, shaders)
    }

    #[test]
    fn a_layer_with_one_shader_pass_is_drawn_by_it_over_its_own_pixels() {
        let (frame, sizes, shaders) = shader_frame(1, true);
        let planned = plan(&frame, Scale::IDENTITY, Size::new(32, 32), &sizes, &shaders);
        assert_eq!(planned.draws.len(), 1);
        let draw = planned.draws[0];
        assert_eq!(draw.kind, PassKind::User(shaders.layers[0][0].key));
        assert_eq!(draw.slot, Some(TextureSlot::Layer(0)), "the layer's own pixels");
        assert_eq!(draw.second, Some(TextureSlot::Backdrop(0)), "its backdrop is bound");
        assert_eq!(planned.user.len(), UNIFORM_STRIDE, "the pass has a block of its own");
        let time = f32::from_ne_bytes(planned.user[32..36].try_into().expect("four bytes"));
        assert_eq!(time, 2.5, "the block carries the time after the eight params");
        let first = f32::from_ne_bytes(planned.user[0..4].try_into().expect("four bytes"));
        assert_eq!(first, 0.0);
    }

    #[test]
    fn a_shader_that_does_not_read_the_backdrop_binds_none() {
        let (frame, sizes, shaders) = shader_frame(1, false);
        let planned = plan(&frame, Scale::IDENTITY, Size::new(32, 32), &sizes, &shaders);
        assert_eq!(planned.draws[0].second, None);
    }

    #[test]
    fn a_solid_whose_pixel_was_not_made_is_drawn_without_its_shader() {
        let (frame, _, shaders) = shader_frame(1, false);
        let sizes = TextureSizes {
            layers: vec![None],
            ..TextureSizes::default()
        };
        let planned = plan(&frame, Scale::IDENTITY, Size::new(32, 32), &sizes, &shaders);
        assert_eq!(planned.draws[0].kind, PassKind::Solid);
    }

    #[test]
    fn a_layer_whose_shader_effect_is_gone_ignores_the_passes_of_the_frame() {
        // The black stand-in of a secure layer in a backdrop has no effects, whatever the frame it came from drew.
        let (_, sizes, shaders) = shader_frame(1, false);
        let mut masked = solid_frame(&[Rect::new(0, 0, 32, 32)], &[]);
        masked.push_layer(Layer::Solid(Solid::new(Rect::new(8, 4, 16, 12), Color::BLACK)));
        let planned = plan(&masked, Scale::IDENTITY, Size::new(32, 32), &sizes, &shaders);
        assert_eq!(planned.draws[0].kind, PassKind::Solid);
    }

    #[test]
    fn several_passes_chain_through_two_alternating_images_and_the_last_reads_the_last_image() {
        for (count, last_image) in [(2, 0), (3, 1), (4, 0)] {
            let (frame, sizes, shaders) = shader_frame(count, false);
            let planned = plan(&frame, Scale::IDENTITY, Size::new(32, 32), &sizes, &shaders);
            assert_eq!(
                planned.draws[0].slot,
                Some(TextureSlot::Chain(0, last_image)),
                "{count} passes"
            );
            assert_eq!(planned.draws[0].kind, PassKind::User(shaders.layers[0][count - 1].key));
            let steps = chain(&frame.layers()[0], 0, Scale::IDENTITY, &sizes, &shaders);
            assert_eq!(steps.len(), count - 1, "every pass but the last is a step");
            let into: Vec<usize> = steps.iter().map(|step| step.into).collect();
            let expected: Vec<usize> = (0..count - 1).map(|step| step % 2).collect();
            assert_eq!(into, expected, "the steps alternate");
            for (index, step) in steps.iter().enumerate() {
                let draw = step.plan.draws[0];
                assert_eq!(draw.kind, PassKind::User(shaders.layers[0][index].key));
                let from = if index == 0 {
                    TextureSlot::Layer(0)
                } else {
                    TextureSlot::Chain(0, (index - 1) % 2)
                };
                assert_eq!(draw.slot, Some(from), "a step reads the layer, then the step before");
                assert_eq!(
                    step.plan.damage,
                    [Rect::new(0, 0, 16, 12)],
                    "and draws all of the image"
                );
                assert_eq!(&step.plan.instances[..6], &[0.0, 0.0, 16.0, 12.0, 16.0, 12.0]);
            }
        }
    }

    #[test]
    fn a_target_that_shows_part_of_the_output_shifts_what_it_draws() {
        let frame = solid_frame(&[Rect::new(10, 10, 8, 8)], &[Rect::new(8, 8, 16, 16)]);
        let target = PlanTarget {
            origin: (10, 10),
            size: Size::new(8, 8),
        };
        let planned = plan_into(
            &frame,
            Scale::IDENTITY,
            Size::new(64, 64),
            target,
            &TextureSizes::default(),
            &Shaders::default(),
        );
        assert_eq!(planned.damage, [Rect::new(0, 0, 8, 8)]);
        assert_eq!(planned.draws[0].scissor, Rect::new(0, 0, 8, 8));
        assert_eq!(
            &planned.instances[..6],
            &[-2.0, -2.0, 16.0, 16.0, 8.0, 8.0],
            "against the target's own size"
        );
    }

    #[test]
    fn the_plans_of_a_frame_are_joined_with_their_offsets_moved() {
        let (frame, sizes, shaders) = shader_frame(1, false);
        let first = plan(&frame, Scale::IDENTITY, Size::new(32, 32), &sizes, &shaders);
        let second = plan(&frame, Scale::IDENTITY, Size::new(32, 32), &sizes, &shaders);
        let mut batch = DrawBatch::default();
        let first = first.append_to(&mut batch);
        let second = second.append_to(&mut batch);
        assert_eq!(first.draws[0].uniform_offset, 0);
        assert_eq!(second.draws[0].uniform_offset as usize, UNIFORM_STRIDE);
        assert_eq!(second.draws[0].user_offset as usize, UNIFORM_STRIDE);
        assert_eq!(second.draws[0].instance, 1);
        assert_eq!(batch.uniforms.len(), 2 * UNIFORM_STRIDE);
        assert_eq!(batch.user.len(), 2 * UNIFORM_STRIDE);
        assert_eq!(batch.instances.len(), 2 * INSTANCE_FLOATS);
    }

    fn border(width: f32, colour: Color) -> Pass {
        Pass::Border(gnoblin_render::Border {
            width,
            offset: 0.0,
            inset: false,
            color: colour,
        })
    }

    fn shadow(inset: bool, blur: f32, opacity: f32) -> Pass {
        Pass::Shadow(Shadow {
            offset: gnoblin_render::Vec3::ZERO,
            blur,
            spread: 0.0,
            opacity,
            color: Color::BLACK,
            frame: false,
            inset,
        })
    }

    /// A frame whose damage is `damage` and whose one clear layer sits at (16, 16, 16, 16) with `passes`.
    fn effects_frame(damage: Rect, passes: Vec<Pass>) -> OutputFrame {
        let mut frame = solid_frame(&[damage], &[]);
        let mut layer = Solid::new(Rect::new(16, 16, 16, 16), Color::from_rgba8(10, 20, 30, 255));
        for pass in passes {
            layer.effects.push(pass).expect("a pass");
        }
        frame.push_layer(Layer::Solid(layer));
        frame
    }

    fn planned_effects(frame: &OutputFrame) -> FramePlan {
        plan(
            frame,
            Scale::IDENTITY,
            Size::new(64, 64),
            &TextureSizes::default(),
            &Shaders::default(),
        )
    }

    /// The float at `index` of the block of draw `draw`: the block's members are `vec4`s, so the colour is at 8 and the
    /// grade at 20.
    fn block_float(planned: &FramePlan, draw: usize, index: usize) -> f32 {
        let at = draw * UNIFORM_STRIDE + index * 4;
        f32::from_ne_bytes(planned.uniforms[at..at + 4].try_into().expect("four bytes"))
    }

    #[test]
    fn a_layers_effects_are_drawn_in_paint_order_whatever_the_list_order() {
        let frame = effects_frame(
            Rect::new(0, 0, 64, 64),
            vec![
                border(2.0, Color::WHITE),
                shadow(true, 4.0, 1.0),
                Pass::Background { color: Color::WHITE },
                shadow(false, 4.0, 1.0),
            ],
        );
        let kinds: Vec<PassKind> = planned_effects(&frame).draws.iter().map(|draw| draw.kind).collect();
        assert_eq!(
            kinds,
            [
                PassKind::Shadow,
                PassKind::Solid,
                PassKind::InsetShadow,
                PassKind::Solid,
                PassKind::Border
            ],
            "outer shadow, background, inset shadow, the layer's own colour, border"
        );
    }

    #[test]
    fn within_one_kind_the_list_is_the_paint_order() {
        let frame = effects_frame(
            Rect::new(0, 0, 64, 64),
            vec![
                border(2.0, Color::from_rgba8(255, 0, 0, 255)),
                border(1.0, Color::BLACK),
            ],
        );
        let planned = planned_effects(&frame);
        // The layer's colour is draw 0; the red border is the first border and the black one is drawn over it.
        assert_eq!(block_float(&planned, 1, 8), 1.0, "the first border is red");
        assert_eq!(block_float(&planned, 2, 8), 0.0, "the second is black");
    }

    #[test]
    fn an_effect_the_damage_does_not_touch_is_not_planned() {
        // The shadow reaches 4 + 4 pixels around the layer, so a damage 12 pixels away misses it and the layer.
        let frame = effects_frame(
            Rect::new(0, 0, 4, 4),
            vec![shadow(false, 4.0, 1.0), border(2.0, Color::WHITE)],
        );
        assert!(planned_effects(&frame).draws.is_empty(), "nothing reaches the damage");
        // Damage that only the shadow reaches draws the shadow alone.
        let frame = effects_frame(Rect::new(9, 20, 4, 4), vec![shadow(false, 4.0, 1.0)]);
        let kinds: Vec<PassKind> = planned_effects(&frame).draws.iter().map(|draw| draw.kind).collect();
        assert_eq!(kinds, [PassKind::Shadow]);
    }

    #[test]
    fn an_effect_that_draws_nothing_plans_nothing() {
        let frame = effects_frame(
            Rect::new(0, 0, 64, 64),
            vec![
                border(0.0, Color::WHITE),
                border(2.0, Color::TRANSPARENT),
                shadow(false, 4.0, 0.0),
                shadow(true, 4.0, 1.0),
                Pass::Background {
                    color: Color::TRANSPARENT,
                },
                Pass::Filter(gnoblin_render::FilterParams::IDENTITY),
            ],
        );
        let kinds: Vec<PassKind> = planned_effects(&frame).draws.iter().map(|draw| draw.kind).collect();
        assert_eq!(
            kinds,
            [PassKind::InsetShadow, PassKind::Solid],
            "only the visible inset shadow and the layer itself"
        );
    }

    #[test]
    fn a_filter_grades_the_colours_of_every_effect_and_leaves_the_pass_to_grade_a_texture() {
        let filter = gnoblin_render::FilterParams {
            blur: 0.0,
            saturate: 0.0,
            brightness: 0.5,
            contrast: 1.0,
        };
        let frame = effects_frame(
            Rect::new(0, 0, 64, 64),
            vec![border(2.0, Color::from_rgba8(255, 0, 0, 255)), Pass::Filter(filter)],
        );
        let planned = planned_effects(&frame);
        let want = grade::apply(
            Grade {
                saturate: 0.0,
                brightness: 0.5,
                contrast: 1.0,
                noise: 0.0,
            },
            Color::from_rgba8(255, 0, 0, 255),
        );
        // Draw 1 is the border: its colour is graded here, and its block carries the identity grade.
        assert_eq!(block_float(&planned, 1, 8), want.r);
        assert_eq!(block_float(&planned, 1, 9), want.g);
        assert_eq!(
            block_float(&planned, 1, 20),
            1.0,
            "a border is not graded by the shader"
        );
        // Draw 0 is the layer's own colour, also graded on the CPU.
        let own = grade::apply(
            Grade {
                saturate: 0.0,
                brightness: 0.5,
                contrast: 1.0,
                noise: 0.0,
            },
            Color::from_rgba8(10, 20, 30, 255),
        );
        assert_eq!(block_float(&planned, 0, 8), own.r);
    }

    #[test]
    fn effects_are_planned_at_physical_sizes() {
        let mut frame = solid_frame(&[Rect::new(0, 0, 64, 64)], &[]);
        let mut layer = Solid::new(Rect::new(8, 8, 8, 8), Color::BLACK);
        layer.effects.push(border(2.0, Color::WHITE)).expect("a border");
        frame.push_layer(Layer::Solid(layer));
        let planned = plan(
            &frame,
            Scale::new(2, 1),
            Size::new(64, 64),
            &TextureSizes::default(),
            &Shaders::default(),
        );
        // The border draw is the second: the layer's rectangle is 16 pixels wide and the band is 4 wide, so the quad is
        // grown by 4 + 1 on each side.
        let at = INSTANCE_FLOATS;
        assert_eq!(&planned.instances[at..at + 4], &[11.0, 11.0, 26.0, 26.0]);
        assert_eq!(
            block_float(&planned, 1, 19),
            4.0,
            "the band's far edge is 4 physical pixels out"
        );
    }
}
