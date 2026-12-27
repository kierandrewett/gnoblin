//! The effects of one layer: outer and inset shadows, the program's glass, the background, the filter, the layer's own
//! pixels and the borders, in the order "Paint order of one layer" in `crates/gnoblin-render-vulkan/DESIGN.md` fixes.
//!
//! The order is by kind, whatever order the effects are listed in; within a kind the list order is the paint order.
//!
//! 1. Outer shadows, on the frame, at the layer's opacity as well as their own.
//! 2. The program's glass, into a group the layer's own paint joins.
//! 3. Backgrounds, then 4. inset shadows, then 5. the layer's pixels, in that group (or on the frame).
//! 6. Borders, on the frame: a border reaches outside the layer, past the group's corner clip.
//!
//! The compositor draws no backdrop blur of its own: a blur behind a layer is a plugin's program.
//!
//! # The filter
//!
//! `Pass::Filter` grades everything the layer paints (shadows, background, inset shadows, content, borders) and may blur it.
//!
//! - A grade alone grades each piece as it is drawn. A solid colour is graded on the CPU by [`grade::apply`], exactly, and
//!   the layer's pixels in the surface pass by `gnoblin_grade`; a plugin's shader pass grades its own result.
//! - A blur draws the pieces into a *picture* of their own at the layer's painted extent grown by the blur's reach, blurs the
//!   picture with horizontal and vertical sweeps of the separable Gaussian, and composes it over the frame with the layer's
//!   tint and opacity, graded as one. It is not clipped by the corner radius, so it spills past the edge. A layer that also
//!   has a program draws that glass first, outside the picture, so the filter does not blur the glass.

use std::time::Instant;

use gnoblin_render::{Effects, FilterParams, Pass, PassInput, Program, ShaderPass};
use gnoblin_render_frame::effect::{
    self, BlurReach, BorderRing, InsetShadow, OuterShadow, ProgramArea, casts_inset, casts_outer, grade_of,
};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::geometry::TextureMap;
use gnoblin_render_frame::grade::{self, Grade};
use gnoblin_render_frame::mesh::{self, Cell};
use gnoblin_render_frame::shader::uniforms::{ProgramBlock, Uniforms};
use gnoblin_types::{Color, Rect, Size};

use crate::gl::{Framebuffer, QuadPlacement, Texture, UserInputs};
use crate::{Painter, Shaded, flipped_mapping, log, program};

/// A layer, in the form each of its effects needs it.
#[derive(Clone, Copy)]
pub(crate) struct EffectLayer<'a> {
    /// The layer's own physical rectangle.
    pub(crate) quad: Rect,
    /// The shape the corner radius rounds, a background and an inset shadow fill and a border runs along: the layer's
    /// silhouette when it is one part of a larger frame, else `quad`.
    pub(crate) shape: Rect,
    pub(crate) radius: f32,
    /// `Some(silhouette)` when the layer's own pixels are rounded to a frame larger than `quad`.
    pub(crate) rounded_to: Option<Rect>,
    /// The solid's straight colour; `None` for a layer of pixels.
    pub(crate) colour: Option<Color>,
    pub(crate) texture: Option<Texture>,
    pub(crate) src: TextureMap,
    pub(crate) tint: Color,
    pub(crate) placement: QuadPlacement,
    /// The picture a shader on the layer reads with `backdrop(uv)`.
    pub(crate) backdrop: Option<Texture>,
    /// The shader passes the frame can draw.
    pub(crate) ready: &'a [&'a ShaderPass],
    pub(crate) effects: &'a Effects,
    /// The grade each piece is drawn with. Identity when the filter grades a picture instead.
    pub(crate) grade: Grade,
    /// The mesh the layer is bent by, over `quad`: each quad of the layer is drawn as its cells ([`EffectLayer::cells`]).
    pub(crate) mesh: Option<&'a gnoblin_render::Mesh>,
}

impl EffectLayer<'_> {
    /// The cells `quad`, a rectangle of this layer's plane, is drawn as: one unmoved cell when the layer is not bent.
    pub(crate) fn cells(&self, quad: Rect, scale: f32) -> Vec<Cell> {
        mesh::cells_of(self.mesh, self.quad, quad, scale)
    }
}

fn shifted(rect: Rect, dx: i32, dy: i32) -> Rect {
    Rect::new(rect.x + dx, rect.y + dy, rect.width, rect.height)
}

impl Painter<'_> {
    /// Binds the canvas again, with the damage as the scissor, after a pass drew into a picture of its own.
    pub(crate) fn rebind_canvas(&mut self) -> Result<(), RenderError> {
        let Self {
            device,
            canvas,
            target,
            clip,
            ..
        } = self;
        device.begin(canvas.as_ref().unwrap_or(*target))?;
        device.scissor(Some(*clip));
        Ok(())
    }

    /// Draws the layer's outer shadows behind it, in list order, at the layer's `opacity` as well as their own: opacity
    /// fades the whole element, its shadows included.
    pub(crate) fn shadows(&mut self, paint: &EffectLayer<'_>, opacity: f32) -> Result<(), RenderError> {
        let factor = self.scale.as_f64() as f32;
        for pass in paint.effects.passes() {
            let Pass::Shadow(shadow) = pass else { continue };
            if !casts_outer(shadow) {
                continue;
            }
            let OuterShadow { quad, blur } =
                OuterShadow::of(if shadow.frame { paint.shape } else { paint.quad }, shadow, factor);
            let mut uniforms = Uniforms::solid(
                quad,
                grade::apply(paint.grade, shadow.color),
                Color::WHITE,
                shadow.opacity * opacity,
            );
            uniforms.corner = paint.radius;
            uniforms.params = [blur, blur, blur, 0.0];
            let Self {
                device, passes, bytes, ..
            } = self;
            passes.shadow.pack(&uniforms, bytes);
            device.draw_cells(
                &passes.shadow,
                bytes,
                None,
                quad,
                None,
                paint.placement,
                &paint.cells(quad, factor),
            )?;
        }
        Ok(())
    }

    /// Fills the layer's shape with each background colour, in list order, below its content.
    pub(crate) fn backgrounds(&mut self, paint: &EffectLayer<'_>, opacity: f32) -> Result<(), RenderError> {
        let factor = self.scale.as_f64() as f32;
        for pass in paint.effects.passes() {
            let Pass::Background { color } = pass else { continue };
            if color.a <= 0.0 {
                continue;
            }
            let mut uniforms = Uniforms::solid(paint.shape, grade::apply(paint.grade, *color), paint.tint, opacity);
            uniforms.corner = paint.radius;
            let Self {
                device, passes, bytes, ..
            } = self;
            passes.solid.pack(&uniforms, bytes);
            let cells = paint.cells(paint.shape, factor);
            device.draw_cells(&passes.solid, bytes, None, paint.shape, None, paint.placement, &cells)?;
        }
        Ok(())
    }

    /// Casts each inset shadow inwards from the edge of the layer's own rectangle, in list order, below its content. An
    /// inset shadow ignores `frame`: it follows the layer's own shape and never its silhouette.
    ///
    /// The layer's tint multiplies the colour here, on the CPU, because the inset pass carries no tint.
    pub(crate) fn inset_shadows(&mut self, paint: &EffectLayer<'_>, opacity: f32) -> Result<(), RenderError> {
        let factor = self.scale.as_f64() as f32;
        for pass in paint.effects.passes() {
            let Pass::Shadow(shadow) = pass else { continue };
            if !casts_inset(shadow) {
                continue;
            }
            let colour = grade::apply(paint.grade, shadow.color);
            let tint = paint.tint;
            let colour = Color::new(
                colour.r * tint.r,
                colour.g * tint.g,
                colour.b * tint.b,
                colour.a * tint.a,
            );
            let cast = InsetShadow::of(shadow, factor);
            let uniforms = Uniforms::inset_shadow(
                paint.quad,
                cast.offset,
                cast.blur,
                cast.spread,
                colour,
                shadow.opacity * opacity,
                paint.radius,
            );
            let Self {
                device, passes, bytes, ..
            } = self;
            passes.inset_shadow.pack(&uniforms, bytes);
            let cells = paint.cells(paint.quad, factor);
            device.draw_cells(
                &passes.inset_shadow,
                bytes,
                None,
                paint.quad,
                None,
                paint.placement,
                &cells,
            )?;
        }
        Ok(())
    }

    /// Draws the borders along the layer's shape, in list order, over everything else. `opacity` is the layer's own, so
    /// a faded window fades its border with it.
    pub(crate) fn borders(&mut self, paint: &EffectLayer<'_>, opacity: f32) -> Result<(), RenderError> {
        let factor = self.scale.as_f64() as f32;
        for pass in paint.effects.passes() {
            let Pass::Border(border) = pass else { continue };
            let Some(BorderRing { quad, grow, band }) = BorderRing::of(paint.shape, border, factor) else {
                continue;
            };
            let colour = grade::apply(paint.grade, border.color);
            let uniforms = Uniforms::border(quad, grow as f32, band, colour, paint.tint, opacity, paint.radius);
            let Self {
                device, passes, bytes, ..
            } = self;
            passes.border.pack(&uniforms, bytes);
            device.draw_cells(
                &passes.border,
                bytes,
                None,
                quad,
                None,
                paint.placement,
                &paint.cells(quad, factor),
            )?;
        }
        Ok(())
    }

    /// Draws the layer's own pixels (or its solid colour, or its shader passes' result) at `opacity`. `grouped` says the
    /// layer is drawn into its blur group, which the last shader pass binds.
    pub(crate) fn content(&mut self, paint: &EffectLayer<'_>, opacity: f32, grouped: bool) -> Result<(), RenderError> {
        if paint.ready.is_empty() {
            let mut uniforms = match paint.colour {
                Some(colour) => {
                    let mut uniforms =
                        Uniforms::solid(paint.quad, grade::apply(paint.grade, colour), paint.tint, opacity);
                    uniforms.corner = paint.radius;
                    uniforms
                }
                None => {
                    let mut uniforms = Uniforms::surface(paint.quad, paint.src, paint.tint, opacity, paint.radius);
                    uniforms.grade = paint.grade.to_array();
                    uniforms
                }
            };
            if let Some(frame) = paint.rounded_to {
                uniforms.round_to(frame);
            }
            let cells = paint.cells(paint.quad, self.scale.as_f64() as f32);
            let Self {
                device, passes, bytes, ..
            } = self;
            let program = if paint.texture.is_some() {
                &passes.surface
            } else {
                &passes.solid
            };
            program.pack(&uniforms, bytes);
            device.draw_cells(program, bytes, None, paint.quad, paint.texture, paint.placement, &cells)
        } else {
            self.draw_shaded(
                paint.ready,
                &Shaded {
                    quad: paint.quad,
                    colour: paint.colour,
                    texture: paint.texture,
                    src: paint.src,
                    tint: paint.tint,
                    opacity,
                    radius: paint.radius,
                    rounded_to: paint.rounded_to,
                    backdrop: paint.backdrop,
                    grade: paint.grade,
                    grouped,
                },
            )
        }
    }

    /// Draws a layer whose filter blurs as a picture: the pieces of the layer into a target
    /// of their own, the blur over that target, then the target over the frame at the layer's tint and opacity, graded.
    pub(crate) fn picture(
        &mut self,
        paint: &EffectLayer<'_>,
        filter: &FilterParams,
        opacity: f32,
    ) -> Result<(), RenderError> {
        let factor = self.scale.as_f64() as f32;
        let BlurReach { radius, reach } = BlurReach::filter(filter, factor);
        let reach = reach as i32;
        // What the pieces cover: the layer, its shape, every outer shadow and every border.
        let painted = effect::painted(paint.quad, paint.shape, paint.effects, factor);
        // Only what can reach the output matters: the picture's blur spills `reach` pixels in.
        let output = Rect::from_size(self.physical);
        let seen = Rect::new(
            output.x - reach,
            output.y - reach,
            output.width + 2 * reach as u32,
            output.height + 2 * reach as u32,
        );
        let Some(painted) = painted.intersection(seen) else {
            return Ok(());
        };
        let extent = Rect::new(
            painted.x - reach,
            painted.y - reach,
            painted.width + 2 * reach as u32,
            painted.height + 2 * reach as u32,
        );
        if extent.intersection(self.clip).is_none() {
            return Ok(());
        }
        let limit = self.device.max_texture_size();
        if extent.width > limit || extent.height > limit {
            log::warn!(
                area = "render",
                "a filtered layer is larger than the driver's texture limit; it is drawn without its filter"
            );
            return Ok(());
        }
        let size = Size::new(extent.width, extent.height);
        let mut leased: Vec<Framebuffer> = Vec::with_capacity(2);
        let drawn = self.picture_into(&mut leased, paint, filter, opacity, extent, size, radius);
        for target in leased {
            self.device.give_back(target);
        }
        drawn
    }

    /// The body of [`Self::picture`]: `leased` takes the targets it makes, for the caller to give back on every path.
    #[allow(clippy::too_many_arguments)]
    fn picture_into(
        &mut self,
        leased: &mut Vec<Framebuffer>,
        paint: &EffectLayer<'_>,
        filter: &FilterParams,
        opacity: f32,
        extent: Rect,
        size: Size,
        radius: f32,
    ) -> Result<(), RenderError> {
        leased.push(self.device.lease(size)?);
        // The pieces, in the picture's own coordinates, with the identity tint, opacity and grade: those belong to the
        // composition, which treats the picture as one.
        let (dx, dy) = (-extent.x, -extent.y);
        let local = EffectLayer {
            quad: shifted(paint.quad, dx, dy),
            shape: shifted(paint.shape, dx, dy),
            rounded_to: paint.rounded_to.map(|frame| shifted(frame, dx, dy)),
            tint: Color::WHITE,
            grade: Grade::IDENTITY,
            ..*paint
        };
        let saved = self.clip;
        let picture = leased.swap_remove(0);
        self.canvas = Some(picture);
        let painted = self.picture_pieces(&local, size);
        self.clip = saved;
        let Some(picture) = self.canvas.take() else {
            return Err(RenderError::Failed);
        };
        leased.insert(0, picture);
        painted?;
        let area = Rect::from_size(size);
        // The blur is the program every blur draws, over the picture as its content. A program that does not compile (or no
        // shader cache) leaves the picture as it is, which the grade then composes: the layer shows unblurred and the
        // frame's shader report says why.
        let mut blurred = leased[0].texture();
        if radius > 0.0
            && let Some(program) = effect::filter_program(filter)
            && self.ready_program(&program)
        {
            let whole = ProgramArea {
                area: extent,
                node: paint.quad,
                factor: self.scale.as_f64() as f32,
            };
            let content = Bound {
                texture: blurred,
                src: flipped_mapping(area, size),
                size,
            };
            let count = program.passes().len();
            let drawn = self.program_pictures(leased, &program, &whole, (None, Some(content)), count);
            self.device.blend_premultiplied()?;
            if let Some(last) = drawn?.last() {
                blurred = last.texture;
            }
        }
        let Self {
            device,
            passes,
            bytes,
            target,
            clip,
            ..
        } = self;
        device.begin(target)?;
        device.scissor(Some(*clip));
        let mut uniforms = Uniforms::surface(extent, flipped_mapping(area, size), paint.tint, opacity, 0.0);
        uniforms.grade = grade_of(filter).to_array();
        passes.surface.pack(&uniforms, bytes);
        device.draw(&passes.surface, bytes, extent, Some(blurred), QuadPlacement::FLAT)
    }

    /// Draws the pieces of a layer into the picture held as the canvas.
    fn picture_pieces(&mut self, local: &EffectLayer<'_>, size: Size) -> Result<(), RenderError> {
        let area = Rect::from_size(size);
        let Self { device, canvas, .. } = self;
        let Some(canvas) = canvas.as_ref() else {
            return Err(RenderError::Failed);
        };
        device.begin(canvas)?;
        device.clear(canvas, Color::TRANSPARENT);
        device.scissor(Some(area));
        self.clip = area;
        self.shadows(local, 1.0)?;
        self.backgrounds(local, 1.0)?;
        self.inset_shadows(local, 1.0)?;
        self.content(local, 1.0, false)?;
        self.borders(local, 1.0)
    }
}

/// An input of a program pass as a draw binds it: the texture, how `uv` maps onto it, and its size in pixels.
#[derive(Clone, Copy)]
struct Bound {
    texture: Texture,
    src: [f32; 4],
    size: Size,
}

/// The picture a program pass reads as `input`: the backdrop and the content when the program has them, or an earlier pass's.
fn bound(
    input: PassInput,
    backdrop: Option<Bound>,
    content: Option<Bound>,
    pictures: &[Bound],
) -> Result<Bound, RenderError> {
    match input {
        PassInput::Backdrop => backdrop,
        PassInput::Content => content,
        PassInput::Pass(earlier) => pictures.get(usize::from(earlier)).copied(),
    }
    .ok_or(RenderError::Failed)
}

impl Painter<'_> {
    /// Draws a layer's program into its group and reports whether it did: every pass but the last into a picture of the
    /// program's area at the pass's scale, and the last over the layer's own rectangle into the group, where the layer's
    /// background and content then go. The group is faded over the frame and cut to the layer's corners as a blur's is.
    ///
    /// A program that reads the backdrop and has none (nested too deep in backdrops), or a pass that does not compile, is
    /// left undrawn with its reason in the frame's shader report, which the node's `skipped` names.
    pub(crate) fn program(
        &mut self,
        paint: &EffectLayer<'_>,
        program: &Program,
        backdrop: Option<Texture>,
    ) -> Result<bool, RenderError> {
        let factor = self.scale.as_f64() as f32;
        let Some(area) = ProgramArea::of(paint.quad, program.pad(), factor, self.physical) else {
            return Ok(false);
        };
        let Some(write) = paint
            .quad
            .intersection(Rect::from_size(self.physical))
            .and_then(|visible| visible.intersection(self.clip))
        else {
            return Ok(false);
        };
        if program.reads(PassInput::Backdrop) && backdrop.is_none() {
            if let Some(timings) = self.timings.as_ref() {
                timings.record_refused(program.key(), "backdrop-unavailable");
            }
            return Ok(false);
        }
        if !self.ready_program(program) {
            return Ok(false);
        }
        self.ensure_scratch()?;
        let mut leased: Vec<Framebuffer> = Vec::new();
        let drawn = self.program_into(&mut leased, paint, program, &area, write, backdrop);
        for target in leased {
            self.device.give_back(target);
        }
        // Back to the damage scissor and the premultiplied blend, which the rest of the layer's passes expect.
        self.device.blend_premultiplied()?;
        self.device.scissor(Some(self.clip));
        drawn.map(|()| true)
    }

    /// A program's backdrop copied out of the frame's target over `area` (a [`ProgramArea`], which lies on the output),
    /// top row first, at the layer's turn and before it draws anything of its own: the picture
    /// [`crate::Gles::build_backdrops`] would have drawn the layers below into, where
    /// [`crate::Gles::program_backdrop_in_target`] found the target holds exactly them over the area. The canvas is
    /// bound again after.
    pub(crate) fn backdrop_from_target(&mut self, area: Rect) -> Result<Framebuffer, RenderError> {
        let picture = self.device.lease(area.size())?;
        let copied = self
            .device
            .blit_between(self.target, &picture, area, Rect::from_size(area.size()), true)
            .and_then(|()| self.rebind_canvas());
        match copied {
            Ok(()) => Ok(picture),
            Err(error) => {
                self.device.give_back(picture);
                Err(error)
            }
        }
    }

    /// Compiles every pass of `program` the cache does not hold, and answers whether all of them compiled. A pass that does
    /// not is cached as refused, so it is compiled once and not once a frame, and the program is reported `compile-failed`.
    fn ready_program(&mut self, program: &Program) -> bool {
        let Self {
            device,
            shaders,
            timings,
            ..
        } = self;
        let Some(shaders) = shaders.as_deref_mut() else {
            return false;
        };
        let mut ready = true;
        for pass in program.passes() {
            let key = pass.key();
            if !shaders.cache.contains(key) {
                let compiled = program::link_program_pass(device, pass.source());
                if let Err(error) = &compiled {
                    log::warn!(
                        area = "render",
                        %error,
                        program = program.key().get(),
                        "a program pass does not compile; the layer is drawn without its program"
                    );
                }
                if let Some((evicted_key, evicted)) = shaders.cache.insert(key, compiled) {
                    shaders.clock.forget(evicted_key);
                    if let Ok(evicted) = evicted {
                        device.delete_program(evicted);
                    }
                }
            }
            ready &= matches!(shaders.cache.get(key), Some(Ok(_)));
        }
        if !ready && let Some(timings) = timings.as_ref() {
            timings.record_refused(program.key(), "compile-failed");
        }
        ready
    }

    /// The body of [`Self::program`]: `leased` takes the pictures it makes, for the caller to give back on every path.
    fn program_into(
        &mut self,
        leased: &mut Vec<Framebuffer>,
        paint: &EffectLayer<'_>,
        program: &Program,
        area: &ProgramArea,
        write: Rect,
        backdrop: Option<Texture>,
    ) -> Result<(), RenderError> {
        let whole = area.size(1);
        let content = if program.reads(PassInput::Content) {
            let picture = self.content_picture(paint, area)?;
            leased.push(picture);
            Some(Bound {
                texture: leased[leased.len() - 1].texture(),
                src: flipped_mapping(Rect::from_size(whole), whole),
                size: whole,
            })
        } else {
            None
        };
        let backdrop = backdrop.map(|texture| Bound {
            texture,
            src: [0.0, 0.0, 1.0, 1.0],
            size: whole,
        });
        let last = program.passes().len() - 1;
        let pictures = self.program_pictures(leased, program, area, (backdrop, content), last)?;
        let pass = &program.passes()[last];
        let first = bound(pass.first(), backdrop, content, &pictures)?;
        let second = pass
            .second()
            .map(|input| bound(input, backdrop, content, &pictures))
            .transpose()?;
        let time = self.program_time();
        let second_src = second.map_or([0.0, 0.0, 1.0, 1.0], |second| second.src);
        let block = area.block(
            pass,
            time,
            first.size,
            second.map(|bound| bound.size),
            whole,
            write,
            second_src,
        );
        self.enter_group()?;
        self.device.scissor(Some(write));
        self.device.blend_replace()?;
        self.program_draw(program, last, &block, first, second, write)
    }

    /// The seconds the shader clock has run, which a pass reads as `t`.
    fn program_time(&self) -> f32 {
        self.shaders
            .as_deref()
            .map_or(0.0, |shaders| shaders.started.elapsed().as_secs_f32())
    }

    /// Draws the first `count` passes of `program` each into a picture of the program's area at the pass's scale, and returns
    /// the pictures, in the order of the passes. `inputs` are what a pass reads of the backdrop and of the content.
    fn program_pictures(
        &mut self,
        leased: &mut Vec<Framebuffer>,
        program: &Program,
        area: &ProgramArea,
        inputs: (Option<Bound>, Option<Bound>),
        count: usize,
    ) -> Result<Vec<Bound>, RenderError> {
        let (backdrop, content) = inputs;
        let mut pictures: Vec<Bound> = Vec::with_capacity(count);
        for (index, pass) in program.passes().iter().enumerate().take(count) {
            let first = bound(pass.first(), backdrop, content, &pictures)?;
            let second = pass
                .second()
                .map(|input| bound(input, backdrop, content, &pictures))
                .transpose()?;
            let time = self.program_time();
            let second_src = second.map_or([0.0, 0.0, 1.0, 1.0], |second| second.src);
            let size = area.size(pass.downscale());
            leased.push(self.device.lease(size)?);
            let picture = leased[leased.len() - 1].texture();
            let block = area.block(
                pass,
                time,
                first.size,
                second.map(|bound| bound.size),
                size,
                area.area,
                second_src,
            );
            let target = &leased[leased.len() - 1];
            self.device.begin(target)?;
            self.device.scissor(Some(Rect::from_size(size)));
            self.device.blend_replace()?;
            self.program_draw(program, index, &block, first, second, Rect::from_size(size))?;
            pictures.push(Bound {
                texture: picture,
                src: flipped_mapping(Rect::from_size(size), size),
                size,
            });
        }
        Ok(pictures)
    }

    /// The layer's own pixels (its texture, or its colour for a solid) in a picture of the program's area, transparent
    /// around the layer: a program's `content` input. No tint, opacity, grade or corner: those are the layer's, drawn later.
    fn content_picture(&mut self, paint: &EffectLayer<'_>, area: &ProgramArea) -> Result<Framebuffer, RenderError> {
        let size = area.size(1);
        let picture = self.device.lease(size)?;
        let local = shifted(paint.quad, -area.area.x, -area.area.y);
        let drawn = (|| {
            self.device.begin(&picture)?;
            self.device.clear(&picture, Color::TRANSPARENT);
            self.device.scissor(Some(Rect::from_size(size)));
            let Self {
                device, passes, bytes, ..
            } = self;
            match (paint.colour, paint.texture) {
                (Some(colour), _) => {
                    let uniforms = Uniforms::solid(local, colour, Color::WHITE, 1.0);
                    passes.solid.pack(&uniforms, bytes);
                    device.draw(&passes.solid, bytes, local, None, QuadPlacement::FLAT)
                }
                (None, Some(texture)) => {
                    let uniforms = Uniforms::surface(local, paint.src, Color::WHITE, 1.0, 0.0);
                    passes.surface.pack(&uniforms, bytes);
                    device.draw(&passes.surface, bytes, local, Some(texture), QuadPlacement::FLAT)
                }
                (None, None) => Ok(()),
            }
        })();
        match drawn {
            Ok(()) => Ok(picture),
            Err(error) => {
                self.device.give_back(picture);
                Err(error)
            }
        }
    }

    /// One draw of pass `index` of `program` over `quad` of the bound target, reading `first` and `second`. Measured, as a
    /// shader's draw is, under the program's key: the watchdog counts what the whole program cost the frame.
    fn program_draw(
        &mut self,
        program: &Program,
        index: usize,
        block: &ProgramBlock,
        first: Bound,
        second: Option<Bound>,
        quad: Rect,
    ) -> Result<(), RenderError> {
        let Self {
            device,
            shaders,
            bytes,
            user_bytes,
            ..
        } = self;
        let Some(shaders) = shaders.as_deref_mut() else {
            return Ok(());
        };
        let Some(pass) = program.passes().get(index) else {
            return Err(RenderError::Failed);
        };
        let Some(Ok(compiled)) = shaders.cache.get(pass.key()) else {
            return Err(RenderError::Failed);
        };
        let uniforms = Uniforms::surface(quad, first.src, Color::WHITE, 1.0, 0.0);
        compiled.pack(&uniforms, bytes);
        block.pack(user_bytes);
        let inputs = UserInputs {
            block: &user_bytes[..],
            backdrop: second.map(|bound| bound.texture),
        };
        let key = program.key();
        let started = shaders.clock.begin(device, key);
        let drawn = device.draw_with(
            compiled,
            bytes,
            Some(inputs),
            quad,
            Some(first.texture),
            QuadPlacement::FLAT,
        );
        shaders.clock.end(device, started, key, Instant::now());
        drawn
    }
}
