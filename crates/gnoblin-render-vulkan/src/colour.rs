#![allow(unsafe_code)]
//! Colour management on Vulkan: a surface's picture converted into its output's working space once per commit, an HDR
//! output composed in half floats, and its HDR10 signal encoded for scan-out ([`gnoblin_render_frame::colour`]).
//!
//! An output composes in one working space ([`OutputFrame::working_space`]): an SDR output in sRGB, in the eight-bit
//! target every pass has always drawn into ([`TARGET_FORMAT`]); an HDR output in extended sRGB with 1.0 at its SDR white,
//! in a target of half floats ([`HDR_FORMAT`]). A pipeline is made for the format of the image it draws into, so the
//! device keeps a [`Drawing`](super::pipeline::Drawing) per format and an output draws with the one of its target.
//!
//! A surface whose description is the working space's (every sRGB or undescribed surface on any output) is sampled from
//! its texture as it is, so nothing here runs for it. Any other surface is drawn by the colour pass (`colour_compute.wgsl`,
//! a compute shader, the transform in push constants) from its texture into a picture of the working format, which the
//! layer passes then sample instead. The picture is kept for the surface while it shows that commit with that transform
//! ([`ColourPictures`]), so a still described surface costs nothing after its first frame. A View's picture is SDR on
//! every output (as on GLES), so a surface inside a View is converted into sRGB.
//!
//! An HDR output's frame ends with the same pass encoding the damage of its target into its signal: BT.2100 PQ on the
//! BT.2020 primaries, in an `A2B10G10R10` image the scan-out copies from. A capture of an HDR output is its SDR picture:
//! the target's values clipped to 0..1, which in the working space are the sRGB codes.
//!
//! # Failure modes
//!
//! 1. **An sRGB surface changes by one code.** No transform, no pass: `tests::colour::an_srgb_surface_is_not_converted`.
//! 2. **The pass and the CPU disagree.** The golden `colour` scene's probes hold the pass to
//!    [`ColourTransform::apply`] on every device the tests run on: `tests::colour::described_surfaces_match_their_goldens`.
//! 3. **A picture is shown for another commit or another output state.** The kept picture names its commit and its
//!    transform; anything else converts again: `tests::colour::a_picture_is_kept_for_its_commit_and_transform`.
//! 4. **The signal is wrong at SDR white.** An HDR output's sRGB white leaves the encode as the PQ code of its
//!    `sdr-white-nits`: `tests::colour::an_hdr_output_sends_sdr_white_at_its_level`.
//! 5. **A device without half-float targets or storage images is asked for HDR.** The formats are checked before
//!    anything is replaced; the output stays SDR and the frame reports the refusal.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ash::vk;
use gnoblin_render_frame::colour::{ColourTransform, HdrLevels, ImageDescription};
use gnoblin_render_frame::frame::{ContentKey, Layer, OutputFrame, SurfaceSource};
use gnoblin_render_frame::shader::sources::colour_compute;
use gnoblin_types::{Rect, Size};

use super::Vulkan;
use super::context::{TARGET_FORMAT, VkContext};
use super::error::VulkanError;
use super::frame::RenderTarget;
use super::memory::VkImage;
use super::pipeline::{DescriptorArena, LongSet, module};
use super::plan::TextureSlot;
use super::shader::{StageKind, compile};
use super::subtree::{ViewRequest, scene_surfaces};
use super::sync::RetireQueue;
use super::textures::{Prepared, write_texture_set};
use crate::log;

/// The target format of an output driven in HDR: half floats, so the working space reaches past SDR white.
pub(super) const HDR_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

/// The format of an HDR output's signal: ten bits a channel, which the HDR10 scan-out buffer is copied from.
pub(super) const SIGNAL_FORMAT: vk::Format = vk::Format::A2B10G10R10_UNORM_PACK32;

/// The bytes of the pass's push constants: the packed transform (five `vec4`) and the region.
const PUSH_BYTES: u32 = 96;

/// The pass's workgroup edge (`@workgroup_size(8, 8)`).
const GROUP: u32 = 8;

/// The WGSL storage format of `format`, for the pass that writes it.
fn storage_name(format: vk::Format) -> Option<&'static str> {
    match format {
        vk::Format::R8G8B8A8_UNORM => Some("rgba8unorm"),
        vk::Format::R16G16B16A16_SFLOAT => Some("rgba16float"),
        vk::Format::A2B10G10R10_UNORM_PACK32 => Some("rgb10a2unorm"),
        _ => None,
    }
}

/// Whether optimal-tiling images of `format` have `features` on the device.
pub(super) fn has_features(context: &VkContext, format: vk::Format, features: vk::FormatFeatureFlags) -> bool {
    // SAFETY: a plain query of the device the context was made on.
    let properties = unsafe {
        context
            .instance()
            .get_physical_device_format_properties(context.physical, format)
    };
    properties.optimal_tiling_features.contains(features)
}

/// The bytes of one texel of `format`, as the renderer reads it back.
pub(super) fn texel_bytes(format: vk::Format) -> usize {
    if format == HDR_FORMAT { 8 } else { 4 }
}

/// Packed eight-bit `r, g, b, a` of `pixels` read back from an image of `format`: the bytes themselves for an eight-bit
/// format, the half floats clipped to 0..1 for the HDR target (in its working space those are the sRGB codes, so this is
/// the output's SDR picture, as a GLES capture of an HDR output is).
pub(super) fn sdr_bytes(pixels: Vec<u8>, format: vk::Format) -> Vec<u8> {
    if format != HDR_FORMAT {
        return pixels;
    }
    pixels
        .as_chunks::<2>()
        .0
        .iter()
        .map(|half| (half_to_f32(u16::from_ne_bytes(*half)).clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect()
}

/// An IEEE half float's value.
fn half_to_f32(half: u16) -> f32 {
    let sign = if half & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((half >> 10) & 0x1f);
    let fraction = f32::from(half & 0x3ff);
    match exponent {
        0 => sign * fraction * 2f32.powi(-24),
        31 if fraction == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + fraction / 1024.0) * 2f32.powi(exponent - 15),
    }
}

/// The colour pass of a device: its layout and a compute pipeline per storage format, made when first used.
pub(super) struct ColourPass {
    context: Rc<VkContext>,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipelines: RefCell<Vec<(vk::Format, vk::Pipeline)>>,
}

impl ColourPass {
    /// The pass's layouts: the source texture and the storage image, and the push constants.
    ///
    /// # Errors
    ///
    /// [`VulkanError::Driver`] when the driver refuses a layout.
    pub(super) fn new(context: &Rc<VkContext>) -> Result<Self, VulkanError> {
        let mut made = Self {
            context: Rc::clone(context),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipelines: RefCell::new(Vec::new()),
        };
        let binding = |index: u32, kind: vk::DescriptorType| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(index)
                .descriptor_type(kind)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        };
        let bindings = [
            binding(0, vk::DescriptorType::SAMPLED_IMAGE),
            binding(1, vk::DescriptorType::STORAGE_IMAGE),
        ];
        let device = &context.device;
        // SAFETY: each description lives until its call returns; a handle is stored as it is made, so `Drop` cleans up a
        // failure part way.
        unsafe {
            made.set_layout = device
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)
                .map_err(|result| VulkanError::driver("vkCreateDescriptorSetLayout", result))?;
            let set_layouts = [made.set_layout];
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .offset(0)
                .size(PUSH_BYTES)];
            made.layout = device
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&set_layouts)
                        .push_constant_ranges(&push),
                    None,
                )
                .map_err(|result| VulkanError::driver("vkCreatePipelineLayout", result))?;
        }
        Ok(made)
    }

    /// The pipeline that writes `format`, made the first time it is asked for.
    ///
    /// # Errors
    ///
    /// [`VulkanError::Driver`] with `ERROR_FORMAT_NOT_SUPPORTED` when the device cannot write `format` as a storage
    /// image, and the error of a module or pipeline the driver refuses.
    pub(super) fn pipeline(&self, format: vk::Format) -> Result<vk::Pipeline, VulkanError> {
        if let Some((_, pipeline)) = self.pipelines.borrow().iter().find(|(held, _)| *held == format) {
            return Ok(*pipeline);
        }
        let unsupported = || {
            VulkanError::driver(
                "a storage image of the colour pass",
                vk::Result::ERROR_FORMAT_NOT_SUPPORTED,
            )
        };
        let name = storage_name(format).ok_or_else(unsupported)?;
        if !has_features(&self.context, format, vk::FormatFeatureFlags::STORAGE_IMAGE) {
            return Err(unsupported());
        }
        let words = compile("colour", &colour_compute(name), StageKind::Compute)?;
        let shader = module(&self.context, "colour", &words)?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(shader)
            .name(c"gnoblin_entry");
        let info = vk::ComputePipelineCreateInfo::default()
            .stage(stage)
            .layout(self.layout);
        let device = &self.context.device;
        // SAFETY: the module and layout are live; a pipeline keeps what it needs of its module.
        let made = unsafe {
            let made = device.create_compute_pipelines(vk::PipelineCache::null(), &[info], None);
            device.destroy_shader_module(shader, None);
            made
        };
        let pipeline = made.map_err(|(_, result)| VulkanError::driver("vkCreateComputePipelines", result))?[0];
        self.pipelines.borrow_mut().push((format, pipeline));
        Ok(pipeline)
    }

    /// A set from `arena` that binds `source` (resting in `SHADER_READ_ONLY_OPTIMAL`) and `destination` (in `GENERAL`).
    ///
    /// # Errors
    ///
    /// The driver's result.
    pub(super) fn set(
        &self,
        arena: &mut DescriptorArena,
        source: vk::ImageView,
        destination: vk::ImageView,
    ) -> Result<vk::DescriptorSet, vk::Result> {
        let set = arena.allocate(self.set_layout)?;
        let read = [vk::DescriptorImageInfo::default()
            .image_view(source)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let written = [vk::DescriptorImageInfo::default()
            .image_view(destination)
            .image_layout(vk::ImageLayout::GENERAL)];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&read),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .image_info(&written),
        ];
        // SAFETY: the set and views are live and the layout matches the set's.
        unsafe { self.context.device.update_descriptor_sets(&writes, &[]) };
        Ok(set)
    }

    /// Records the pass over `region` of the destination of `set` with `pipeline`.
    pub(super) fn dispatch(
        &self,
        cmd: vk::CommandBuffer,
        pipeline: vk::Pipeline,
        set: vk::DescriptorSet,
        transform: &ColourTransform,
        region: Rect,
    ) {
        let mut push: Vec<u8> = transform
            .pack()
            .iter()
            .flatten()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        for value in [
            region.x as f32,
            region.y as f32,
            region.width as f32,
            region.height as f32,
        ] {
            push.extend_from_slice(&value.to_ne_bytes());
        }
        let device = &self.context.device;
        // SAFETY: the command buffer is recording, the pipeline and set were made with this layout, and the push constants
        // are the range the layout declares.
        unsafe {
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
            device.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::COMPUTE, self.layout, 0, &[set], &[]);
            device.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::COMPUTE, 0, &push);
            device.cmd_dispatch(cmd, region.width.div_ceil(GROUP), region.height.div_ceil(GROUP), 1);
        }
    }
}

impl Drop for ColourPass {
    fn drop(&mut self) {
        let device = &self.context.device;
        // SAFETY: the device waited for its last frame; a null handle is a no-op.
        unsafe {
            for (_, pipeline) in self.pipelines.borrow().iter() {
                device.destroy_pipeline(*pipeline, None);
            }
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

/// A surface's picture in a working space: a storage image the pass writes and the layer passes sample through its set.
pub(super) struct Picture {
    image: VkImage,
    set: LongSet,
}

/// One surface's picture, and what it was drawn from.
struct Kept {
    commit: u64,
    transform: ColourTransform,
    picture: Picture,
}

/// The pictures of the surfaces an output converted, by surface.
#[derive(Default)]
pub(super) struct ColourPictures {
    kept: HashMap<u64, Kept>,
    /// The surfaces whose picture the frame being drawn reads.
    drawn: Vec<u64>,
}

impl ColourPictures {
    /// Ends a frame that signals `value`: the pictures it did not read go once the frames that may have are done.
    pub(super) fn frame_drawn(&mut self, retire: &mut RetireQueue, value: u64) {
        let drawn = std::mem::take(&mut self.drawn);
        let gone: Vec<u64> = self
            .kept
            .keys()
            .filter(|surface| !drawn.contains(surface))
            .copied()
            .collect();
        for surface in gone {
            if let Some(kept) = self.kept.remove(&surface) {
                retire.push(value, kept.picture);
            }
        }
    }

    /// Gives back the pictures of `surfaces`, which a frame that failed meant to draw: they hold nothing now.
    pub(super) fn forget(&mut self, surfaces: &[u64], retire: &mut RetireQueue, value: u64) {
        for surface in surfaces {
            if let Some(kept) = self.kept.remove(surface) {
                retire.push(value, kept.picture);
            }
        }
        self.drawn.clear();
    }

    /// Gives back every picture: the working space changed.
    pub(super) fn clear(&mut self, retire: &mut RetireQueue, value: u64) {
        for (_, kept) in self.kept.drain() {
            retire.push(value, kept.picture);
        }
        self.drawn.clear();
    }

    /// How many surfaces' pictures are kept.
    #[cfg(test)]
    pub(super) fn held(&self) -> usize {
        self.kept.len()
    }
}

/// One conversion a frame records: its source drawn through `transform` into `image`, through `set`.
pub(super) struct Convert {
    image: vk::Image,
    set: vk::DescriptorSet,
    pipeline: vk::Pipeline,
    size: (u32, u32),
    transform: ColourTransform,
}

/// What a frame converts: the passes to record, the set each converted texture slot is drawn with instead, the pictures
/// made for this frame alone, and the surfaces whose kept picture it writes.
#[derive(Default)]
pub(super) struct Converted {
    pub(super) converts: Vec<Convert>,
    pub(super) sets: Vec<(TextureSlot, vk::DescriptorSet)>,
    pub(super) transient: Vec<Picture>,
    pub(super) surfaces: Vec<u64>,
}

/// An HDR output's signal image and the levels it was made for.
pub(super) struct Signal {
    pub(super) image: VkImage,
}

impl Vulkan {
    /// The working space this output composes in.
    pub(super) fn working_space(&self) -> ImageDescription {
        self.hdr.map_or(ImageDescription::SRGB, |levels| levels.working())
    }

    /// Drives the output in HDR10 with `hdr`, or in SDR with `None`: an HDR output's target is half floats in its
    /// working space, an SDR one's eight bits. A change replaces the target and every image of its format (the depth
    /// image, the view pass's copy, the averaged image, the effect images) and gives back every converted picture and the
    /// signal, because what they hold means something else now, and answers `true`: the next frame is painted whole. The
    /// old target is kept when the new one cannot be made.
    ///
    /// # Errors
    ///
    /// The driver's result: a device without half-float colour targets or storage images cannot drive an HDR output.
    pub(super) fn set_hdr(&mut self, hdr: Option<HdrLevels>) -> Result<bool, vk::Result> {
        if self.hdr == hdr {
            return Ok(false);
        }
        let format = if hdr.is_some() { HDR_FORMAT } else { TARGET_FORMAT };
        let device = Rc::clone(&self.device);
        let before = device.context.timeline.submitted();
        if format != self.drawing.passes.format {
            if hdr.is_some() {
                let target = vk::FormatFeatureFlags::COLOR_ATTACHMENT
                    | vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
                    | vk::FormatFeatureFlags::TRANSFER_SRC
                    | vk::FormatFeatureFlags::TRANSFER_DST
                    | vk::FormatFeatureFlags::STORAGE_IMAGE;
                if !has_features(&device.context, HDR_FORMAT, target)
                    || !has_features(&device.context, SIGNAL_FORMAT, vk::FormatFeatureFlags::STORAGE_IMAGE)
                {
                    log::warn!(
                        area = "render",
                        "this Vulkan device cannot draw an HDR output (half-float targets or ten-bit storage images); the output stays SDR"
                    );
                    return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
                }
            }
            let drawing = device.drawing(format).map_err(|error| {
                log::warn!(area = "render", %error, "the pipelines of an HDR output could not be made; the output stays SDR");
                vk::Result::ERROR_INITIALIZATION_FAILED
            })?;
            let target = RenderTarget::new(&device.context, &drawing.passes, self.physical)?;
            self.clear_target(target.image.raw())?;
            if !self.listening.contains(&format) {
                drawing.shaders.borrow().listen(self.redraw.clone());
                self.listening.push(format);
            }
            self.drawing = drawing;
            let old = std::mem::replace(&mut self.target, target);
            let mut retire = device.retire.borrow_mut();
            retire.push(before, old);
            if let Some(depth) = self.depth.take() {
                retire.push(before, depth);
            }
            if let Some(scratch) = self.scratch.take() {
                retire.push(before, scratch);
            }
            if let Some(shown) = self.shown.take() {
                retire.push(before, shown);
            }
            self.blur_images.clear(&mut retire, before);
            self.cursor_under = super::frame::Saved::default();
        }
        let mut retire = device.retire.borrow_mut();
        self.colour.clear(&mut retire, before);
        for signal in [self.signal.take(), self.shown_signal.take()].into_iter().flatten() {
            retire.push(before, signal.image);
        }
        self.hdr = hdr;
        Ok(true)
    }

    /// Plans the conversions of the frame's described surfaces: the layers of `frame` into the output's working space,
    /// and the surfaces of the Views it draws (`fresh`) into sRGB. A surface that cannot be converted is logged and drawn
    /// as its texture is.
    pub(super) fn plan_colour(
        &mut self,
        frame: &OutputFrame,
        fresh: &[ViewRequest<'_>],
        prepared: &Prepared,
    ) -> Converted {
        let mut converted = Converted::default();
        let space = self.working_space();
        for (slot, view) in &prepared.views {
            let (surface, target, format) = match *slot {
                TextureSlot::Layer(index) => match frame.layers().get(index) {
                    Some(Layer::Surface(surface)) if !matches!(surface.source, SurfaceSource::View(_)) => {
                        (surface, space, self.drawing.passes.format)
                    }
                    _ => continue,
                },
                TextureSlot::Scene(number, layer) => {
                    let Some(request) = fresh.get(number) else { continue };
                    let Some((_, surface)) =
                        scene_surfaces(request.scene.eyes(request.capture)).find(|(index, _)| *index == layer)
                    else {
                        continue;
                    };
                    (surface, ImageDescription::SRGB, TARGET_FORMAT)
                }
                _ => continue,
            };
            let source = surface.source.colour().copied().unwrap_or(ImageDescription::SRGB);
            let Some(transform) = ColourTransform::between(&source, &target) else {
                continue;
            };
            let Some(size) = prepared
                .sizes
                .iter()
                .find(|(held, _)| held == slot)
                .map(|(_, size)| *size)
            else {
                continue;
            };
            let wanted = Wanted {
                key: surface.content.as_deref(),
                source: *view,
                size,
                transform,
                format,
            };
            match self.convert(&wanted, &mut converted) {
                Ok(set) => converted.sets.push((*slot, set)),
                Err(result) => log::warn!(
                    area = "render",
                    ?result,
                    "a surface could not be converted into its output's colour space; it is drawn as sRGB"
                ),
            }
        }
        converted
    }

    /// The set the layer passes sample `wanted`'s picture through: the kept one when it is of the same commit and
    /// transform, else a picture the frame converts (the kept one's image again when it has the size and format).
    fn convert(&mut self, wanted: &Wanted<'_>, converted: &mut Converted) -> Result<vk::DescriptorSet, vk::Result> {
        let device = Rc::clone(&self.device);
        let (width, height) = wanted.size;
        let fits = |picture: &Picture| {
            picture.image.width() == width
                && picture.image.height() == height
                && picture.image.format() == wanted.format
        };
        if let Some(key) = wanted.key
            && let Some(kept) = self.colour.kept.get(&key.surface)
            && kept.commit == key.commit
            && kept.transform == wanted.transform
            && fits(&kept.picture)
        {
            self.colour.drawn.push(key.surface);
            return Ok(kept.picture.set.set);
        }
        let pipeline = device.colour.pipeline(wanted.format).map_err(|error| {
            log::warn!(area = "render", %error, "the colour pass could not be made");
            vk::Result::ERROR_FEATURE_NOT_PRESENT
        })?;
        let old = wanted.key.and_then(|key| self.colour.kept.remove(&key.surface));
        let picture = match old {
            Some(kept) if fits(&kept.picture) => kept.picture,
            other => {
                if let Some(kept) = other {
                    // A frame in flight may still sample it.
                    device
                        .retire
                        .borrow_mut()
                        .push(device.context.timeline.submitted(), kept.picture);
                }
                let image = VkImage::new(
                    &device.context,
                    width,
                    height,
                    wanted.format,
                    vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
                    false,
                )?;
                let set = device.pipelines.long_sets.allocate(device.pipelines.texture_layout)?;
                write_texture_set(&device.context, set.set, image.view(), device.pipelines.linear);
                Picture { image, set }
            }
        };
        let compute = device.colour.set(
            &mut self.ring.slot_mut(self.active).arena,
            wanted.source,
            picture.image.view(),
        )?;
        converted.converts.push(Convert {
            image: picture.image.raw(),
            set: compute,
            pipeline,
            size: wanted.size,
            transform: wanted.transform,
        });
        let set = picture.set.set;
        match wanted.key {
            Some(key) => {
                self.colour.kept.insert(
                    key.surface,
                    Kept {
                        commit: key.commit,
                        transform: wanted.transform,
                        picture,
                    },
                );
                self.colour.drawn.push(key.surface);
                converted.surfaces.push(key.surface);
            }
            None => converted.transient.push(picture),
        }
        Ok(set)
    }

    /// Records the frame's conversions, after its uploads: each picture is written whole and made readable to the layer
    /// passes.
    pub(super) fn record_colour(&self, converted: &Converted) {
        let slot = self.slot();
        for convert in &converted.converts {
            // Whatever the picture held is replaced; an earlier frame that sampled it is waited for.
            slot.barrier(
                convert.image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::GENERAL,
                (vk::PipelineStageFlags::FRAGMENT_SHADER, vk::AccessFlags::SHADER_READ),
                (vk::PipelineStageFlags::COMPUTE_SHADER, vk::AccessFlags::SHADER_WRITE),
            );
            let (width, height) = convert.size;
            self.device.colour.dispatch(
                slot.cmd,
                convert.pipeline,
                convert.set,
                &convert.transform,
                Rect::new(0, 0, width, height),
            );
            slot.barrier(
                convert.image,
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                (vk::PipelineStageFlags::COMPUTE_SHADER, vk::AccessFlags::SHADER_WRITE),
                (vk::PipelineStageFlags::FRAGMENT_SHADER, vk::AccessFlags::SHADER_READ),
            );
        }
    }

    /// Records the encode of `damage` of an HDR output's target into its signal, at the end of a frame. A signal made
    /// anew (the first frame, a new size) is encoded whole. It rests in `GENERAL`, which a copy out of it reads.
    ///
    /// # Errors
    ///
    /// The driver's result: the signal or the pass's set cannot be made.
    pub(super) fn record_signal(&mut self, damage: &[Rect]) -> Result<(), vk::Result> {
        if self.hdr.is_none() {
            return Ok(());
        }
        let size = self.physical;
        let fresh = self.ensure_signal(size, false)?;
        let Some(signal) = self.signal.as_ref() else {
            return Ok(());
        };
        let signal = (signal.image.raw(), signal.image.view());
        let source = (self.target.image.raw(), self.target.image.view());
        let whole = [Rect::new(0, 0, size.width, size.height)];
        self.encode(source, signal, fresh, if fresh { &whole[..] } else { damage })
    }

    /// Records the encode of the whole shown image (what `downsample.rs` averaged and turned, `size` pixels) of an HDR
    /// output into a signal of its own, for a scan-out buffer that is not the target's size or way up, and answers that
    /// signal's image; `None` for an SDR output. The shown image is averaged in the working space (linear light, so the
    /// average of a highlight is right) and only then encoded.
    ///
    /// # Errors
    ///
    /// The driver's result: the signal or the pass's set cannot be made.
    pub(super) fn record_shown_signal(&mut self, size: Size) -> Result<Option<vk::Image>, vk::Result> {
        if self.hdr.is_none() {
            return Ok(None);
        }
        let Some(shown) = self.shown.as_ref() else {
            return Ok(None);
        };
        let source = (shown.image.raw(), shown.image.view());
        let fresh = self.ensure_signal(size, true)?;
        let Some(signal) = self.shown_signal.as_ref() else {
            return Ok(None);
        };
        let signal = (signal.image.raw(), signal.image.view());
        self.encode(source, signal, fresh, &[Rect::new(0, 0, size.width, size.height)])?;
        Ok(Some(signal.0))
    }

    /// Makes the signal (`shown`: the shown image's, else the target's) an image of `size`, retiring one of another size,
    /// and answers whether it is new, which holds nothing yet.
    fn ensure_signal(&mut self, size: Size, shown: bool) -> Result<bool, vk::Result> {
        let device = Rc::clone(&self.device);
        let held = if shown {
            &mut self.shown_signal
        } else {
            &mut self.signal
        };
        if held
            .as_ref()
            .is_some_and(|signal| signal.image.width() == size.width && signal.image.height() == size.height)
        {
            return Ok(false);
        }
        let image = VkImage::new(
            &device.context,
            size.width,
            size.height,
            SIGNAL_FORMAT,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC,
            false,
        )?;
        if let Some(old) = held.replace(Signal { image }) {
            device
                .retire
                .borrow_mut()
                .push(device.context.timeline.submitted(), old.image);
        }
        Ok(true)
    }

    /// Records the encode of `rects` of `source` (a picture in the working space that rests as a colour attachment) into
    /// `signal` (resting in `GENERAL`, or holding nothing when `fresh`), with the HDR output's signal transform. Both
    /// are left as they were found, the signal readable to a copy.
    fn encode(
        &mut self,
        source: (vk::Image, vk::ImageView),
        signal: (vk::Image, vk::ImageView),
        fresh: bool,
        rects: &[Rect],
    ) -> Result<(), vk::Result> {
        let Some(levels) = self.hdr else {
            return Ok(());
        };
        let Some(transform) = ColourTransform::between(&levels.working(), &levels.signal()) else {
            return Ok(());
        };
        let device = Rc::clone(&self.device);
        let pipeline = device
            .colour
            .pipeline(SIGNAL_FORMAT)
            .map_err(|_| vk::Result::ERROR_FORMAT_NOT_SUPPORTED)?;
        let (source_image, source_view) = source;
        let (signal_image, signal_view) = signal;
        let set = device
            .colour
            .set(&mut self.ring.slot_mut(self.active).arena, source_view, signal_view)?;
        let slot = self.slot();
        slot.barrier(
            source_image,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            (
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            ),
            (vk::PipelineStageFlags::COMPUTE_SHADER, vk::AccessFlags::SHADER_READ),
        );
        slot.barrier(
            signal_image,
            if fresh {
                vk::ImageLayout::UNDEFINED
            } else {
                vk::ImageLayout::GENERAL
            },
            vk::ImageLayout::GENERAL,
            (vk::PipelineStageFlags::TRANSFER, vk::AccessFlags::TRANSFER_READ),
            (vk::PipelineStageFlags::COMPUTE_SHADER, vk::AccessFlags::SHADER_WRITE),
        );
        for rect in rects {
            device.colour.dispatch(slot.cmd, pipeline, set, &transform, *rect);
        }
        slot.barrier(
            signal_image,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::GENERAL,
            (vk::PipelineStageFlags::COMPUTE_SHADER, vk::AccessFlags::SHADER_WRITE),
            (vk::PipelineStageFlags::TRANSFER, vk::AccessFlags::TRANSFER_READ),
        );
        slot.barrier(
            source_image,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            (vk::PipelineStageFlags::COMPUTE_SHADER, vk::AccessFlags::empty()),
            (
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            ),
        );
        Ok(())
    }
}

/// A texture a frame converts: its surface's key, its view and size, and the transform into a picture of `format`.
struct Wanted<'a> {
    key: Option<&'a ContentKey>,
    source: vk::ImageView,
    size: (u32, u32),
    transform: ColourTransform,
    format: vk::Format,
}
