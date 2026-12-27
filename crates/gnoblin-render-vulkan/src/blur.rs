//! The blur of a layer, planned: the images a layer's glass, group and picture are drawn through.
//!
//! A frame has no pass that reads the target it is drawing, so a layer does not read it: what a program reads is drawn into
//! an image of its own, from the layers below, which is what a plugin's `backdrop(uv)` does too. Everything here is pure: it
//! turns the frame into jobs (a plan drawn into an image), and the recorder draws them before the frame does. A partial
//! redraw therefore draws the same pixels a full one does, whatever the target held before. The compositor draws no
//! backdrop blur of its own: a blur behind a layer is a plugin's program.
//!
//! # A layer with a program
//!
//! The program's inputs are drawn into pictures of its area, every pass but the last into a picture at the pass's scale, and
//! the last over the layer's visible rectangle into the layer's *group*, an image of the part of the layer that is on the
//! output, which then also holds the background, the inset shadows and the layer's own pixels. The frame composes the
//! group over itself at the layer's opacity, clipped to its corners.
//!
//! # A layer with a filter that blurs
//!
//! Everything the layer paints (its shadows, background, inset shadows, pixels and borders) is drawn into a *picture* of
//! its painted rectangle grown by the blur's reach, blurred by the blur program every blur in Gnoblin draws (`gnoblin_blur`)
//! with that picture as its content, and composed over the frame with the layer's tint, opacity and the filter's grade. The
//! picture is not clipped to the corners, so it spills past the edge. A layer that also has a program draws the glass first,
//! outside the picture, so the filter does not blur it.
//!
//! # Which layers
//!
//! Only a layer whose result reaches something drawn this frame is planned: a panel nobody damaged costs nothing.
//! A layer is needed when its group or picture meets the damage, or the region another program or a shader reads.

use std::collections::BTreeSet;

use gnoblin_render::{FilterParams, Pass, PassInput, Program, ProgramPass};
use gnoblin_render_frame::effect::{BlurReach, ProgramArea};
use gnoblin_render_frame::frame::{BackdropInput, Layer, OutputFrame};
use gnoblin_render_frame::shader::uniforms::Uniforms;
use gnoblin_types::{Color, Rect, Scale, Size};

use super::plan::{
    FramePlan, PassKind, Pieces, PlanTarget, QuadDraw, Shaders, TextureSizes, TextureSlot, damage_of, image_plan,
    layer_shape, plan_content, plan_into_damage, plan_pieces,
};

/// The code of a program left out because its backdrop cannot be built: GLES reports the same.
const BACKDROP_UNAVAILABLE: &str = "backdrop-unavailable";

/// The code of a program left out because its pictures are larger than the device makes.
const IMAGE_FAILED: &str = "image-failed";

/// A layer's glass: the group image of the part of the layer that is on the output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Glass {
    /// The image, by id.
    pub image: u32,
    /// Where it lies on the output.
    pub rect: Rect,
}

/// A layer's picture: what a filter that blurs blurs and grades.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BlurPicture {
    pub image: u32,
    /// Where it lies on the output.
    pub extent: Rect,
    /// The filter, whose grade the composition applies.
    pub filter: FilterParams,
}

/// What a layer with a blur draws from.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum BlurState {
    /// The images could not be made (an image past the device's limit): the layer is drawn without its blur.
    Unavailable,
    /// Nothing the layer's blur makes reaches anything drawn this frame. Its shadows and borders still draw.
    Skipped { picture: bool },
    /// The layer's images are drawn by earlier passes of the frame.
    Drawn {
        glass: Option<Glass>,
        picture: Option<BlurPicture>,
    },
}

impl BlurState {
    /// Whether the layer's pieces are in a picture and not drawn on the frame.
    pub(super) fn has_picture(&self) -> bool {
        match self {
            Self::Unavailable => false,
            Self::Skipped { picture } => *picture,
            Self::Drawn { picture, .. } => picture.is_some(),
        }
    }
}

/// One pass drawn into an image before the frame.
#[derive(Clone, Debug)]
pub(super) struct BlurJob {
    /// The layer the pass is for, which orders it among the passes of the frame.
    pub index: usize,
    /// The image it draws into.
    pub image: u32,
    pub size: Size,
    /// The colour the image starts as where the plan draws, when it is not clear: the frame's background.
    pub background: Option<Color>,
    pub plan: FramePlan,
}

/// The jobs of a frame and the images they need.
#[derive(Clone, Debug, Default)]
pub(super) struct BlurPlan {
    /// Every image the jobs and the frame use, by id and size. An id may be drawn into again once nothing reads it.
    pub images: Vec<(u32, Size)>,
    /// The passes, bottom layer first.
    pub jobs: Vec<BlurJob>,
}

/// The images of a plan, and which of them may be drawn into again.
#[derive(Default)]
struct Images {
    all: Vec<(u32, Size)>,
    free: Vec<(u32, Size)>,
}

impl Images {
    /// An image of `size`, one that was released if there is one.
    fn temporary(&mut self, size: Size) -> u32 {
        if let Some(at) = self.free.iter().position(|(_, held)| *held == size) {
            return self.free.swap_remove(at).0;
        }
        self.kept(size)
    }

    /// An image nothing releases: the frame reads it.
    fn kept(&mut self, size: Size) -> u32 {
        let id = self.all.len() as u32;
        self.all.push((id, size));
        id
    }

    fn release(&mut self, id: u32) {
        if let Some(entry) = self.all.iter().find(|(held, _)| *held == id) {
            self.free.push(*entry);
        }
    }
}

/// What the planner reads of a frame.
pub(super) struct Inputs<'a> {
    pub frame: &'a OutputFrame,
    pub scale: Scale,
    pub physical: Size,
    pub sizes: &'a TextureSizes,
    /// The largest edge of an image the device makes.
    pub limit: u32,
    /// Regions of the output that something other than the frame reads, in physical pixels: what a shader's backdrop covers.
    pub reads: &'a [Rect],
}

/// A layer with a filter that blurs or a program, as the planner measures it.
struct MeasuredLayer<'a> {
    index: usize,
    /// The part of the layer's rectangle that is on the output.
    visible: Option<Rect>,
    /// The filter, when it blurs.
    filter: Option<FilterParams>,
    /// The program, when the layer has one whose every pass has a pipeline this frame. It draws the glass.
    program: Option<ProgramUse<'a>>,
    /// The layer's own rectangle on the output.
    quad: Rect,
    painted: Rect,
    factor: f32,
}

/// A layer's program and what its passes read.
struct ProgramUse<'a> {
    program: &'a Program,
    /// Where its pictures lie on the output.
    area: ProgramArea,
    /// The layers below, secure ones black, over the area: its `backdrop` input, when a pass reads it.
    backdrop: Option<BackdropInput>,
}

/// `rect` grown by `by` on every side.
fn grown(rect: Rect, by: u32) -> Rect {
    Rect::new(
        rect.x.saturating_sub(by as i32),
        rect.y.saturating_sub(by as i32),
        rect.width + 2 * by,
        rect.height + 2 * by,
    )
}

/// An image a pass draws or reads, and its size in pixels.
type PictureAt = (u32, Size);

/// One draw of `pass` over `quad` of an image of `target` pixels, reading the images `first` and `second` (`second` is bound at
/// set 2 too when the pass has one input, so a source that calls `second` never reads an unbound set). `covered` is the part of
/// the area the draw covers.
#[allow(clippy::too_many_arguments)]
fn pass_draw(
    program: &Program,
    pass: &ProgramPass,
    area: &ProgramArea,
    time: f32,
    inputs: ((u32, Size), Option<(u32, Size)>),
    quad: Rect,
    target: Size,
    covered: Rect,
) -> QuadDraw {
    // Every input covers the whole area, so `uv` over the area is the texture coordinate.
    let full = [0.0, 0.0, 1.0, 1.0];
    let (first, second) = inputs;
    QuadDraw {
        kind: PassKind::Program {
            pass: pass.key(),
            program: program.key(),
        },
        slot: Some(TextureSlot::Image(first.0)),
        second: Some(TextureSlot::Image(second.unwrap_or(first).0)),
        quad,
        uniforms: Uniforms::surface(quad, full, Color::WHITE, 1.0, 0.0),
        block: Some(area.block(pass, time, first.1, second.map(|(_, size)| size), target, covered, full)),
    }
}

/// The planner's state: the jobs so far and the images they use.
struct Planner<'a> {
    inputs: &'a Inputs<'a>,
    images: Images,
    jobs: Vec<BlurJob>,
}

impl Planner<'_> {
    fn job(&mut self, index: usize, image: u32, size: Size, quads: &[QuadDraw]) {
        self.jobs.push(BlurJob {
            index,
            image,
            size,
            background: None,
            plan: image_plan(size, quads),
        });
    }

    /// The picture of a layer: its pieces, blurred, in an image of `extent`. Returns the picture.
    ///
    /// The blur is the program every blur draws (`shaders.filters`), over the pieces as its content, drawn the way a layer's
    /// program is; the last pass makes the picture at full resolution. A layer whose program has no pipeline yet has its
    /// pieces as they are.
    fn picture(
        &mut self,
        shaders: &Shaders,
        layer: &MeasuredLayer<'_>,
        extent: Rect,
        filter: FilterParams,
    ) -> BlurPicture {
        let inputs = self.inputs;
        let index = layer.index;
        let size = Size::new(extent.width, extent.height);
        let blur = shaders.filters.get(&index);
        // Nothing but the program's passes reads the pieces when there is one, so they are an image to be released after.
        let pieces = if blur.is_some() {
            self.images.temporary(size)
        } else {
            self.images.kept(size)
        };
        let plan = plan_pieces(
            &inputs.frame.layers()[index],
            index,
            inputs.scale,
            inputs.sizes,
            shaders,
            extent,
            Pieces::Picture,
            &[],
        );
        self.jobs.push(BlurJob {
            index,
            image: pieces,
            size,
            background: None,
            plan,
        });
        let mut image = pieces;
        if let Some(program) = blur {
            let area = ProgramArea {
                area: extent,
                node: layer.quad,
                factor: layer.factor,
            };
            let mut held = vec![pieces];
            let count = program.passes().len();
            let content = Some((pieces, size));
            // The passes read only the pieces and each other, so a program that cannot be planned leaves the pieces as the
            // picture, which the frame reads, and nothing is released.
            if let Some(pictures) = self.passes(shaders, index, program, &area, (None, content), count, true, &mut held)
            {
                if let Some((last, _)) = pictures.last() {
                    image = *last;
                }
                for released in held {
                    self.images.release(released);
                }
            }
        }
        BlurPicture { image, extent, filter }
    }

    /// Draws the first `count` passes of `program`, each into an image of the program's area at the pass's scale, and returns
    /// the images in the order of the passes. The last of them is one the frame keeps when `keep_last`; the others are put in
    /// `held`, for the caller to release once nothing reads them. `inputs` are the images a pass reads as the backdrop and as
    /// the content. `None` when a pass reads an input the program does not have.
    #[allow(clippy::too_many_arguments)]
    fn passes(
        &mut self,
        shaders: &Shaders,
        index: usize,
        program: &Program,
        area: &ProgramArea,
        inputs: (Option<PictureAt>, Option<PictureAt>),
        count: usize,
        keep_last: bool,
        held: &mut Vec<u32>,
    ) -> Option<Vec<PictureAt>> {
        let (backdrop, content) = inputs;
        let mut pictures: Vec<(u32, Size)> = Vec::with_capacity(count);
        for (at, pass) in program.passes().iter().enumerate().take(count) {
            let bind = |input: PassInput| match input {
                PassInput::Backdrop => backdrop,
                PassInput::Content => content,
                PassInput::Pass(earlier) => pictures.get(usize::from(earlier)).copied(),
            };
            let first = bind(pass.first())?;
            let second = match pass.second() {
                Some(input) => Some(bind(input)?),
                None => None,
            };
            let size = area.size(pass.downscale());
            let image = if keep_last && at + 1 == count {
                self.images.kept(size)
            } else {
                let image = self.images.temporary(size);
                held.push(image);
                image
            };
            let quad = Rect::new(0, 0, size.width, size.height);
            let draw = pass_draw(
                program,
                pass,
                area,
                shaders.time,
                (first, second),
                quad,
                size,
                area.area,
            );
            self.job(index, image, size, &[draw]);
            pictures.push((image, size));
        }
        Some(pictures)
    }

    /// The glass of a layer with a program: its inputs drawn into pictures of the program's area, every pass but the last into
    /// a picture of the area at the pass's scale, and the last over the layer's visible rectangle into its group, where its
    /// background and content then go. Returns the group, or `None` when a pass reads an input the program does not have.
    fn program(
        &mut self,
        shaders: &Shaders,
        layer: &MeasuredLayer<'_>,
        visible: Rect,
        pieces: Pieces,
    ) -> Option<Glass> {
        let inputs = self.inputs;
        let index = layer.index;
        let used = layer.program.as_ref()?;
        let (program, area) = (used.program, &used.area);
        let whole = area.size(1);
        let mut held: Vec<u32> = Vec::new();
        let backdrop = match &used.backdrop {
            Some(input) => {
                let image = self.images.temporary(whole);
                let plan = plan_into_damage(
                    &input.frame,
                    inputs.scale,
                    inputs.physical,
                    PlanTarget {
                        origin: (area.area.x, area.area.y),
                        size: whole,
                    },
                    inputs.sizes,
                    shaders,
                    vec![area.area],
                );
                self.jobs.push(BlurJob {
                    index,
                    image,
                    size: whole,
                    background: Some(input.frame.background()),
                    plan,
                });
                held.push(image);
                Some((image, whole))
            }
            None => None,
        };
        let content = program.reads(PassInput::Content).then(|| {
            let image = self.images.temporary(whole);
            let plan = plan_content(
                &inputs.frame.layers()[index],
                index,
                inputs.scale,
                inputs.sizes,
                area.area,
            );
            self.jobs.push(BlurJob {
                index,
                image,
                size: whole,
                background: None,
                plan,
            });
            held.push(image);
            (image, whole)
        });
        let last = program.passes().len().checked_sub(1)?;
        let pictures = self.passes(
            shaders,
            index,
            program,
            area,
            (backdrop, content),
            last,
            false,
            &mut held,
        )?;
        let pass = &program.passes()[last];
        let bind = |input: PassInput| match input {
            PassInput::Backdrop => backdrop,
            PassInput::Content => content,
            PassInput::Pass(earlier) => pictures.get(usize::from(earlier)).copied(),
        };
        let first = bind(pass.first())?;
        let second = match pass.second() {
            Some(input) => Some(bind(input)?),
            None => None,
        };
        // The last pass draws the layer's own rectangle into its group, whose content follows.
        let size = Size::new(visible.width, visible.height);
        let group = self.images.kept(size);
        let lead = [pass_draw(
            program,
            pass,
            area,
            shaders.time,
            (first, second),
            visible,
            whole,
            visible,
        )];
        let plan = plan_pieces(
            &inputs.frame.layers()[index],
            index,
            inputs.scale,
            inputs.sizes,
            shaders,
            visible,
            pieces,
            &lead,
        );
        self.jobs.push(BlurJob {
            index,
            image: group,
            size,
            background: None,
            plan,
        });
        // Nothing reads the inputs and the pictures past the last pass.
        for image in held {
            self.images.release(image);
        }
        Some(Glass {
            image: group,
            rect: visible,
        })
    }
}

/// The layers of the frame with a filter that blurs or a drawable program (one in `programs`), measured.
fn measure<'a>(inputs: &Inputs<'a>, programs: &BTreeSet<usize>) -> Vec<MeasuredLayer<'a>> {
    let frame: &'a OutputFrame = inputs.frame;
    let output = Rect::new(0, 0, inputs.physical.width, inputs.physical.height);
    let mut found = Vec::new();
    for (index, layer) in frame.layers().iter().enumerate() {
        let effects = match layer {
            Layer::Solid(solid) => &solid.effects,
            Layer::Surface(surface) => &surface.effects,
            Layer::Overlay(_) => continue,
        };
        let filter = effects.passes().iter().find_map(|pass| match pass {
            Pass::Filter(filter) if filter.blur > 0.0 => Some(*filter),
            _ => None,
        });
        let program = effects.program().filter(|_| programs.contains(&index));
        if filter.is_none() && program.is_none() {
            continue;
        }
        let Some(shape) = layer_shape(layer, index, inputs.scale, inputs.sizes) else {
            continue;
        };
        let program = program.and_then(|program| {
            let area = ProgramArea::of(shape.quad, program.pad(), shape.factor, inputs.physical)?;
            let backdrop = if program.reads(PassInput::Backdrop) {
                let Some(input) = frame.program_input(index) else {
                    frame
                        .shader_timings()
                        .record_refused(program.key(), BACKDROP_UNAVAILABLE);
                    return None;
                };
                Some(input)
            } else {
                None
            };
            Some(ProgramUse {
                program,
                area,
                backdrop,
            })
        });
        found.push(MeasuredLayer {
            index,
            visible: shape.quad.intersection(output),
            filter,
            program,
            quad: shape.quad,
            painted: shape.painted,
            factor: shape.factor,
        });
    }
    found
}

/// The rectangle of a layer's picture: what it paints grown by the blur's reach, kept to what can reach the output.
fn extent_of(layer: &MeasuredLayer<'_>, filter: &FilterParams, output: Rect) -> Option<Rect> {
    let reach = BlurReach::filter(filter, layer.factor).reach;
    // Only what can reach the output matters: the blur spills `reach` pixels in.
    let seen = grown(output, reach);
    let painted = layer.painted.intersection(seen)?;
    Some(grown(painted, reach))
}

/// Plans the blurs and programs of `inputs.frame` and records in `shaders` what each layer with one draws from.
pub(super) fn plan(inputs: &Inputs<'_>, shaders: &mut Shaders) -> BlurPlan {
    let layers = measure(inputs, &shaders.programs);
    if layers.is_empty() {
        return BlurPlan::default();
    }
    let output = Rect::new(0, 0, inputs.physical.width, inputs.physical.height);
    // The rectangles of each layer's result, and whether it can be made at all.
    struct Wanted {
        glass: Option<(Rect, Rect)>,
        picture: Option<(Rect, FilterParams)>,
    }
    let wanted: Vec<Wanted> = layers
        .iter()
        .map(|layer| {
            let glass = layer
                .program
                .as_ref()
                .zip(layer.visible)
                .map(|(used, visible)| (visible, used.area.area));
            let fits = |rect: Rect| rect.width <= inputs.limit && rect.height <= inputs.limit;
            if let (Some(used), Some((_, region))) = (&layer.program, glass)
                && !fits(region)
            {
                inputs
                    .frame
                    .shader_timings()
                    .record_refused(used.program.key(), IMAGE_FAILED);
            }
            let glass = glass.filter(|(_, region)| fits(*region));
            let picture = layer
                .filter
                .and_then(|filter| extent_of(layer, &filter, output).map(|extent| (extent, filter)))
                .filter(|(extent, _)| extent.width <= inputs.limit && extent.height <= inputs.limit);
            Wanted { glass, picture }
        })
        .collect();
    // From the top: a layer is needed when its result meets the damage or what another needed layer or a shader reads.
    let mut readers = damage_of(inputs.frame, inputs.scale, inputs.physical);
    readers.extend_from_slice(inputs.reads);
    let mut needed: BTreeSet<usize> = BTreeSet::new();
    for (layer, want) in layers.iter().zip(&wanted).rev() {
        let meets = |rect: Rect| readers.iter().any(|reader| reader.intersects(rect));
        let used = want.glass.is_some_and(|(visible, _)| meets(visible))
            || want.picture.is_some_and(|(extent, _)| meets(extent));
        if used {
            needed.insert(layer.index);
            if let Some((_, region)) = want.glass {
                readers.push(region);
            }
        }
    }
    let mut planner = Planner {
        inputs,
        images: Images::default(),
        jobs: Vec::new(),
    };
    for (layer, want) in layers.iter().zip(&wanted) {
        let made = want.glass.is_some() || want.picture.is_some();
        let state = if !needed.contains(&layer.index) {
            if made || layer.visible.is_none() {
                // What the blur makes meets nothing drawn this frame: only the shadows and borders around it can.
                BlurState::Skipped {
                    picture: want.picture.is_some(),
                }
            } else {
                // The images would be past what the device makes, so the layer is drawn without its blur.
                BlurState::Unavailable
            }
        } else {
            // A picture that cannot be made leaves the filter to its grade, drawn piece by piece, which the layer's normal
            // draws do; so does a glass that cannot be.
            let picture = want
                .picture
                .map(|(extent, filter)| planner.picture(shaders, layer, extent, filter));
            let pieces = if picture.is_some() {
                Pieces::Glass
            } else {
                Pieces::Group
            };
            let glass = match want.glass {
                Some((visible, _)) => planner.program(shaders, layer, visible, pieces),
                None => None,
            };
            if want.glass.is_some() && glass.is_none() && picture.is_none() {
                // A program none of whose glass could be planned: the layer is drawn as if it had none.
                BlurState::Unavailable
            } else {
                BlurState::Drawn { glass, picture }
            }
        };
        shaders.blurs.insert(layer.index, state);
    }
    BlurPlan {
        images: planner.images.all,
        jobs: planner.jobs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_render_frame::frame::Solid;

    const SIZE: Size = Size::new(64, 64);

    fn filtered(dst: Rect, blur: f32) -> Layer {
        let mut layer = Solid::new(dst, Color::WHITE);
        layer
            .effects
            .push(Pass::Filter(FilterParams {
                blur,
                ..FilterParams::default()
            }))
            .expect("a filter");
        Layer::Solid(layer)
    }

    fn frame(damage: Rect, layers: Vec<Layer>) -> OutputFrame {
        let mut frame = OutputFrame::new();
        frame.push_damage(damage);
        frame.push_layer(Layer::Solid(Solid::new(Rect::new(0, 0, 64, 64), Color::WHITE)));
        for layer in layers {
            frame.push_layer(layer);
        }
        frame
    }

    fn planned(frame: &OutputFrame, reads: &[Rect], limit: u32) -> (BlurPlan, Shaders) {
        let sizes = TextureSizes {
            layers: vec![None; frame.layers().len()],
            ..TextureSizes::default()
        };
        let mut shaders = Shaders::default();
        let blurs = plan(
            &Inputs {
                frame,
                scale: Scale::IDENTITY,
                physical: SIZE,
                sizes: &sizes,
                limit,
                reads,
            },
            &mut shaders,
        );
        (blurs, shaders)
    }

    #[test]
    fn a_filtered_layer_nothing_reads_is_not_planned() {
        let layer = filtered(Rect::new(40, 40, 20, 20), 2.0);
        let frame = frame(Rect::new(0, 0, 8, 8), vec![layer]);
        let (blurs, shaders) = planned(&frame, &[], 1000);
        assert!(blurs.jobs.is_empty() && blurs.images.is_empty());
        assert_eq!(shaders.blurs.get(&1), Some(&BlurState::Skipped { picture: true }));
        // What a shader's backdrop covers is a reader.
        let (blurs, shaders) = planned(&frame, &[Rect::new(30, 30, 20, 20)], 1000);
        assert!(!blurs.jobs.is_empty());
        assert!(matches!(shaders.blurs.get(&1), Some(BlurState::Drawn { .. })));
    }

    #[test]
    fn a_picture_too_large_for_the_device_is_left_to_the_grade_alone() {
        let mut layer = Solid::new(Rect::new(8, 8, 48, 48), Color::WHITE);
        layer
            .effects
            .push(Pass::Filter(FilterParams {
                blur: 20.0,
                ..FilterParams::default()
            }))
            .expect("a filter");
        let frame = frame(Rect::new(0, 0, 64, 64), vec![Layer::Solid(layer)]);
        let (_, shaders) = planned(&frame, &[], 1000);
        assert!(matches!(
            shaders.blurs.get(&1),
            Some(BlurState::Drawn { picture: Some(_), .. })
        ));
        let (blurs, shaders) = planned(&frame, &[], 64);
        assert!(blurs.jobs.is_empty());
        assert_eq!(
            shaders.blurs.get(&1),
            Some(&BlurState::Unavailable),
            "drawn as the layer's kind says"
        );
    }

    #[test]
    fn a_picture_holds_what_the_layer_paints_grown_by_the_reach() {
        let mut layer = Solid::new(Rect::new(20, 20, 16, 16), Color::WHITE);
        layer
            .effects
            .push(Pass::Filter(FilterParams {
                blur: 6.0,
                ..FilterParams::default()
            }))
            .expect("a filter");
        let frame = frame(Rect::new(0, 0, 64, 64), vec![Layer::Solid(layer)]);
        let (blurs, shaders) = planned(&frame, &[], 1000);
        let Some(BlurState::Drawn {
            picture: Some(picture),
            glass: None,
        }) = shaders.blurs.get(&1)
        else {
            panic!("a picture");
        };
        // The picture is the 16 pixel layer grown by what the blur program reads around a pixel: 22 for a radius of 6.
        let reach = BlurReach::filter(
            &FilterParams {
                blur: 6.0,
                ..FilterParams::default()
            },
            1.0,
        )
        .reach;
        assert_eq!(reach, 22);
        assert_eq!(picture.extent, grown(Rect::new(20, 20, 16, 16), reach));
        assert_eq!(
            blurs.jobs.len(),
            1,
            "the pieces alone, while the program has no pipeline"
        );
    }

    #[test]
    fn a_picture_with_the_blur_program_is_the_pieces_then_each_pass_and_the_last_pass_is_the_picture() {
        let filter = FilterParams {
            blur: 6.0,
            ..FilterParams::default()
        };
        let mut layer = Solid::new(Rect::new(20, 20, 16, 16), Color::WHITE);
        layer.effects.push(Pass::Filter(filter)).expect("a filter");
        let frame = frame(Rect::new(0, 0, 64, 64), vec![Layer::Solid(layer)]);
        let program = gnoblin_render_frame::effect::filter_program(&filter).expect("a program");
        let sizes = TextureSizes {
            layers: vec![None; frame.layers().len()],
            ..TextureSizes::default()
        };
        let mut shaders = Shaders::default();
        shaders.filters.insert(1, program.clone());
        let blurs = plan(
            &Inputs {
                frame: &frame,
                scale: Scale::IDENTITY,
                physical: SIZE,
                sizes: &sizes,
                limit: 1000,
                reads: &[],
            },
            &mut shaders,
        );
        let Some(BlurState::Drawn {
            picture: Some(picture),
            glass: None,
        }) = shaders.blurs.get(&1)
        else {
            panic!("a picture");
        };
        assert_eq!(
            blurs.jobs.len(),
            1 + program.passes().len(),
            "the pieces, then one job for each pass"
        );
        let last = blurs.jobs.last().expect("a job");
        assert_eq!(last.image, picture.image, "the last pass draws the picture");
        assert_eq!(
            last.size,
            Size::new(picture.extent.width, picture.extent.height),
            "at full resolution"
        );
    }
}
