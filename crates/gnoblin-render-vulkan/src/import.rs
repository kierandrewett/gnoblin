#![allow(unsafe_code)]
//! GPU import of a client's dmabuf (design decision 2): any tiling the device samples, and two-plane YUV.
//!
//! A device with `VK_EXT_image_drm_format_modifier`, `VK_EXT_external_memory_dma_buf` (and `VK_KHR_external_memory_fd`)
//! and `VK_EXT_queue_family_foreign` imports a client's buffer as an image over the client's own memory: one image for a
//! packed RGB buffer, with every memory plane its modifier has (compression metadata included), and one image per plane
//! for NV12 and P010 (`R8` and `R8G8`, or `R16` and `R16G16`). [`ImportSupport`] asks the driver which modifiers it
//! imports and samples for each of those formats, and only those are offered to clients.
//!
//! The texture cache does not sample the client's memory frame after frame. When a surface's commit is new, the import
//! pass (`shaders::YUV_COMPUTE`, a compute shader) writes the texture the layer passes sample (`R8G8B8A8`, the buffer's
//! size, the right way up): a packed buffer is copied, a YUV one converted with the matrix of the client's encoding
//! ([`gnoblin_render_frame::yuv`]). A buffer of more than eight bits a channel (`ABGR2101010`, `ARGB2101010` and their
//! padded forms, and P010) gets a texture as wide as it is (`A2B10G10R10`, or half floats on a device that cannot
//! store to that), so its precision reaches the colour pass and an HDR output's working space ([`Importer::texture_format`]).
//! The pass is its own submission, and [`Importer::convert`] waits for it, so the
//! client's buffer is free again when the frame that shows the commit is recorded: a client that reuses a buffer after
//! its `wl_buffer.release` cannot write over pixels the GPU has yet to read, implicit sync or not. The wait costs one
//! small GPU round trip per new commit of a GPU buffer; the copy or conversion itself is a few microseconds of GPU time.
//!
//! # Failure modes
//!
//! 1. **A modifier the device cannot sample is offered, and the client's buffer draws as garbage.** A pair is offered only
//!    when the driver lists the modifier for the format with sampling, and says it can import a dma-buf of it
//!    ([`ImportSupport::query`]).
//! 2. **A plane that is no GPU memory reaches the driver.** [`unmappable`] is asked first, as on every path.
//! 3. **Planes of different buffers are imported as one image.** A packed buffer's memory planes are bound from one
//!    memory object, so every plane must name the same dma-buf; a buffer whose planes do not is refused.
//! 4. **A buffer the client writes again is read late.** The pass is waited for before the frame is recorded (above).
//! 5. **Ownership of the client's memory is not handed over.** Each image is acquired from `VK_QUEUE_FAMILY_FOREIGN_EXT`
//!    before the pass and released back to it after, as the extension asks.

use std::cell::RefCell;
use std::ffi::CStr;
use std::os::fd::{AsRawFd as _, BorrowedFd, IntoRawFd as _};
use std::rc::Rc;

use ash::vk;
use smithay::backend::allocator::dmabuf::{Dmabuf, WeakDmabuf};
use smithay::backend::allocator::{Buffer as _, Format, Fourcc, Modifier};

use gnoblin_render_frame::dmabuf::unmappable;
use gnoblin_render_frame::frame::ClientDmabuf;
use gnoblin_render_frame::shader::sources::{YUV_COMPUTE, yuv_compute};
use gnoblin_render_frame::yuv::YuvPlanes;

use super::context::{TARGET_FORMAT, VkContext, WAIT_TIMEOUT};
use super::error::VulkanError;
use super::formats::{import_formats, import_layout, layout, plane_format, wide};
use super::memory::{RenderCounters, VkBuffer, VkImage, colour_range};
use super::pipeline::module;
use super::shader::{StageKind, compile};
use crate::log;

/// The extensions GPU import needs, all of them.
const NEEDED: [&CStr; 4] = [
    c"VK_KHR_external_memory_fd",
    c"VK_EXT_external_memory_dma_buf",
    c"VK_EXT_image_drm_format_modifier",
    c"VK_EXT_queue_family_foreign",
];

/// The bytes of the import pass's uniform block: five `vec4`.
const BLOCK_BYTES: usize = 80;

/// The plane formats of the two-plane YUV formats.
const PLANE_FORMATS: [Fourcc; 4] = [Fourcc::R8, Fourcc::Gr88, Fourcc::R16, Fourcc::Gr1616];

/// A modifier the device imports a fourcc in, and how many memory planes a buffer of it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Importable {
    fourcc: Fourcc,
    modifier: u64,
    planes: u32,
}

/// The format and modifier pairs the device imports as images.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ImportSupport {
    importable: Vec<Importable>,
    /// What [`ImportSupport::formats`] answers, worked out once.
    offered: Vec<Format>,
    /// The pairs a scan-out buffer may be imported in to be written on the GPU (`scanout.rs`): a blit destination the
    /// driver imports from a dma-buf.
    scanout: Vec<Importable>,
}

/// The formats a scan-out buffer is allocated in: eight bits, and ten for an HDR output.
const SCANOUT_FORMATS: [Fourcc; 3] = [Fourcc::Xrgb8888, Fourcc::Argb8888, Fourcc::Xrgb2101010];

impl ImportSupport {
    /// Asks the driver, for each packed format a client's buffer is imported in (the offered eight-bit ones and the
    /// ten-bit ones) and each YUV plane format, which modifiers it lists with sampling (and linear filtering, for a plane)
    /// and imports from a dma-buf; and for each scan-out format, which it lists as a blit destination and imports for
    /// one.
    fn query(context: &VkContext) -> Self {
        let instance = context.instance();
        let mut importable = Vec::new();
        for fourcc in import_formats().chain(PLANE_FORMATS) {
            let Some(format) = import_layout(fourcc)
                .map(|layout| layout.format)
                .or_else(|| plane_format(fourcc))
            else {
                continue;
            };
            let mut needs = vk::FormatFeatureFlags::SAMPLED_IMAGE;
            if plane_format(fourcc).is_some() {
                needs |= vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
            }
            for (modifier, planes, features) in modifiers(instance, context.physical, format) {
                if features.contains(needs)
                    && imports(
                        instance,
                        context.physical,
                        format,
                        modifier,
                        vk::ImageUsageFlags::SAMPLED,
                    )
                {
                    importable.push(Importable {
                        fourcc,
                        modifier,
                        planes,
                    });
                }
            }
        }
        let mut scanout = Vec::new();
        for fourcc in SCANOUT_FORMATS {
            let Some(format) = import_layout(fourcc).map(|layout| layout.format) else {
                continue;
            };
            for (modifier, planes, features) in modifiers(instance, context.physical, format) {
                if features.contains(vk::FormatFeatureFlags::BLIT_DST)
                    && imports(
                        instance,
                        context.physical,
                        format,
                        modifier,
                        vk::ImageUsageFlags::TRANSFER_DST,
                    )
                {
                    scanout.push(Importable {
                        fourcc,
                        modifier,
                        planes,
                    });
                }
            }
        }
        Self {
            scanout,
            ..Self::of(importable)
        }
    }

    /// The modifiers a scan-out buffer of `fourcc` may have to be written on the GPU.
    pub(super) fn scanout_modifiers(&self, fourcc: Fourcc) -> Vec<Modifier> {
        self.scanout
            .iter()
            .filter(|entry| entry.fourcc == fourcc)
            .map(|entry| Modifier::from(entry.modifier))
            .collect()
    }

    /// Every pair a buffer may have to be written on the GPU: [`ImportSupport::scanout_modifiers`] of each format.
    pub(super) fn written_formats(&self) -> Vec<Format> {
        self.scanout
            .iter()
            .map(|entry| Format {
                code: entry.fourcc,
                modifier: Modifier::from(entry.modifier),
            })
            .collect()
    }

    /// The support of a device that imports `importable`.
    fn of(importable: Vec<Importable>) -> Self {
        let mut support = Self {
            importable,
            offered: Vec::new(),
            scanout: Vec::new(),
        };
        support.offered = support.offered();
        support
    }

    fn find(&self, fourcc: Fourcc, modifier: u64) -> Option<Importable> {
        self.importable
            .iter()
            .find(|entry| entry.fourcc == fourcc && entry.modifier == modifier)
            .copied()
    }

    /// The pairs a client may share: each packed format in every modifier imported, and NV12 and P010 in every modifier
    /// both of their planes are imported in as one memory plane each.
    pub(super) fn formats(&self) -> Vec<Format> {
        self.offered.clone()
    }

    fn offered(&self) -> Vec<Format> {
        let mut formats: Vec<Format> = self
            .importable
            .iter()
            .filter(|entry| import_layout(entry.fourcc).is_some())
            .map(|entry| Format {
                code: entry.fourcc,
                modifier: Modifier::from(entry.modifier),
            })
            .collect();
        for code in [Fourcc::Nv12, Fourcc::P010] {
            let Some(planes) = YuvPlanes::of(code) else { continue };
            for luma in self
                .importable
                .iter()
                .filter(|entry| entry.fourcc == planes.luma && entry.planes == 1)
            {
                if self
                    .find(planes.chroma, luma.modifier)
                    .is_some_and(|chroma| chroma.planes == 1)
                {
                    formats.push(Format {
                        code,
                        modifier: Modifier::from(luma.modifier),
                    });
                }
            }
        }
        formats
    }

    /// Whether `dmabuf` is taken by GPU import: its format and modifier are offered by [`ImportSupport::formats`].
    pub(super) fn takes(&self, dmabuf: &Dmabuf) -> bool {
        self.offered.contains(&dmabuf.format())
    }
}

/// The modifiers the driver lists for `format`, with each one's memory plane count and the features of the format in it.
fn modifiers(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    format: vk::Format,
) -> Vec<(u64, u32, vk::FormatFeatureFlags)> {
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: a plain query of a physical device of this instance; the list has no array yet, so the driver writes the
    // count only.
    unsafe { instance.get_physical_device_format_properties2(physical, format, &mut properties) };
    let count = list.drm_format_modifier_count as usize;
    if count == 0 {
        return Vec::new();
    }
    let mut entries = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut entries);
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: as above, with an array of the count the driver gave.
    unsafe { instance.get_physical_device_format_properties2(physical, format, &mut properties) };
    let written = list.drm_format_modifier_count as usize;
    entries
        .iter()
        .take(written)
        .map(|entry| {
            (
                entry.drm_format_modifier,
                entry.drm_format_modifier_plane_count,
                entry.drm_format_modifier_tiling_features,
            )
        })
        .collect()
}

/// Whether the driver imports an image of `format` in `modifier` from a dma-buf for `usage`.
fn imports(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    format: vk::Format,
    modifier: u64,
    usage: vk::ImageUsageFlags,
) -> bool {
    let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(usage)
        .push_next(&mut external_info)
        .push_next(&mut modifier_info);
    let mut external = vk::ExternalImageFormatProperties::default();
    let mut properties = vk::ImageFormatProperties2::default().push_next(&mut external);
    // SAFETY: a plain query; every structure chained lives until the call returns.
    let answered = unsafe { instance.get_physical_device_image_format_properties2(physical, &info, &mut properties) };
    answered.is_ok()
        && external
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
}

/// An image over memory of another process or device: the image, the imported memory and, for an image that is sampled,
/// a view.
pub(super) struct Plane {
    context: Rc<VkContext>,
    pub(super) image: vk::Image,
    memory: vk::DeviceMemory,
    /// Null for an image that is only ever written by a transfer.
    view: vk::ImageView,
}

impl Drop for Plane {
    fn drop(&mut self) {
        // SAFETY: the pass that used the image was waited for, and nothing else holds these handles; a null view is
        // ignored by the driver.
        unsafe {
            self.context.device.destroy_image_view(self.view, None);
            self.context.device.destroy_image(self.image, None);
            self.context.device.free_memory(self.memory, None);
        }
    }
}

/// What one memory plane of an image is made of: the client's descriptor, offset and stride.
struct Layout<'a> {
    fd: BorrowedFd<'a>,
    offset: u32,
    stride: u32,
}

/// How one image is imported.
struct Wanted<'a> {
    format: vk::Format,
    width: u32,
    height: u32,
    modifier: u64,
    /// Whether the fourth channel is padding, read as one.
    opaque: bool,
    /// The memory planes, all of one dma-buf.
    planes: Vec<Layout<'a>>,
    /// What the image is used for: sampled (with a view), or a blit's destination (no view).
    usage: vk::ImageUsageFlags,
}

/// The import pass and what it needs: the device's support, a command buffer and fence of its own, the compute pipeline
/// and its one descriptor set.
pub(super) struct Importer {
    context: Rc<VkContext>,
    pub(super) support: ImportSupport,
    memory_fd: ash::khr::external_memory_fd::Device,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    /// The pass writing an eight-bit texture (`R8G8B8A8`).
    pipeline: vk::Pipeline,
    /// The pass writing the texture of a buffer of more than eight bits a channel, in [`Importer::wide_format`].
    wide_pipeline: vk::Pipeline,
    /// The texture format of a buffer of more than eight bits a channel: `A2B10G10R10` where the device stores to it,
    /// and half floats (which every device stores to) elsewhere.
    wide_format: vk::Format,
    descriptors: vk::DescriptorPool,
    sampler: vk::Sampler,
    uniform: VkBuffer,
    /// Linear packed buffers the driver would not import as an image, left to the linear path for their life. This is
    /// the one CPU copy kept, for bytes with no GPU path on this device: memory the device cannot reach (a udmabuf or
    /// other system-memory dma-buf a discrete GPU cannot map) cannot be imported at all, so the only way to show the
    /// client's pixels is to map and copy them, as a shm buffer is. A YUV buffer is never left here: it is converted on
    /// the GPU or refused.
    cpu_only: RefCell<Vec<WeakDmabuf>>,
}

impl Importer {
    /// The importer of `context`'s device, or `None` when the device lacks an extension import needs or imports no
    /// format: the linear path of `dmabuf.rs` is all it has then.
    ///
    /// # Errors
    ///
    /// The [`VulkanError`] of a pass that does not compile or a driver call that fails.
    pub(super) fn new(context: &Rc<VkContext>) -> Result<Option<Self>, VulkanError> {
        let missing: Vec<_> = NEEDED
            .iter()
            .filter(|name| !context.has_extension(name))
            .map(|name| name.to_string_lossy())
            .collect();
        if !missing.is_empty() {
            let missing = missing.join(", ");
            // A layer can hide them (RenderDoc's, with ENABLE_VULKAN_RENDERDOC_CAPTURE=1), and then every client buffer,
            // capture and cast is copied on the CPU: say so once, where it is decided.
            log::info!(
                area = "render",
                %missing,
                "the Vulkan device imports and writes no dmabuf as an image (an extension is missing or hidden by a \
                 layer), so client buffers and captures are copied through mappings"
            );
            return Ok(None);
        }
        let support = ImportSupport::query(context);
        if support.importable.is_empty() {
            log::info!(
                area = "render",
                "the Vulkan device imports no dmabuf format as an image"
            );
            return Ok(None);
        }
        let (wide_format, wide_storage) = wide_texture(context);
        let words = compile("import", YUV_COMPUTE, StageKind::Compute)?;
        let wide_words = compile("import (ten bits)", &yuv_compute(wide_storage), StageKind::Compute)?;
        let device = &context.device;
        let memory_fd = ash::khr::external_memory_fd::Device::new(context.instance(), device);
        let uniform = VkBuffer::new(context, BLOCK_BYTES, vk::BufferUsageFlags::UNIFORM_BUFFER, false)
            .map_err(|result| VulkanError::driver("create the import block", result))?;
        let mut importer = Self {
            context: Rc::clone(context),
            support,
            memory_fd,
            pool: vk::CommandPool::null(),
            cmd: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            wide_pipeline: vk::Pipeline::null(),
            wide_format,
            descriptors: vk::DescriptorPool::null(),
            sampler: vk::Sampler::null(),
            uniform,
            cpu_only: RefCell::new(Vec::new()),
        };
        // Each handle is stored as it is made, so a failure part way is cleaned up by `Drop`.
        importer.create(&words, &wide_words)?;
        Ok(Some(importer))
    }

    fn create(&mut self, words: &[u32], wide_words: &[u32]) -> Result<(), VulkanError> {
        let device = &self.context.device;
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.context.family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        // SAFETY: each call below creates a handle on this device from a description that lives until it returns.
        unsafe {
            self.pool = device
                .create_command_pool(&pool_info, None)
                .map_err(|result| VulkanError::driver("vkCreateCommandPool", result))?;
            let buffers = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(|result| VulkanError::driver("vkAllocateCommandBuffers", result))?;
            self.cmd = buffers[0];
            self.fence = device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(|result| VulkanError::driver("vkCreateFence", result))?;
            let binding = |index: u32, kind: vk::DescriptorType| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(index)
                    .descriptor_type(kind)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            };
            let bindings = [
                binding(0, vk::DescriptorType::UNIFORM_BUFFER),
                binding(1, vk::DescriptorType::SAMPLED_IMAGE),
                binding(2, vk::DescriptorType::SAMPLED_IMAGE),
                binding(3, vk::DescriptorType::SAMPLER),
                binding(4, vk::DescriptorType::STORAGE_IMAGE),
            ];
            self.set_layout = device
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)
                .map_err(|result| VulkanError::driver("vkCreateDescriptorSetLayout", result))?;
            let set_layouts = [self.set_layout];
            self.layout = device
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts), None)
                .map_err(|result| VulkanError::driver("vkCreatePipelineLayout", result))?;
            let sizes = [
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::UNIFORM_BUFFER,
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLED_IMAGE,
                    descriptor_count: 2,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLER,
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_IMAGE,
                    descriptor_count: 1,
                },
            ];
            self.descriptors = device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes),
                    None,
                )
                .map_err(|result| VulkanError::driver("vkCreateDescriptorPool", result))?;
            let sampler = vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .max_lod(0.0);
            self.sampler = device
                .create_sampler(&sampler, None)
                .map_err(|result| VulkanError::driver("vkCreateSampler", result))?;
            for (name, words, made_into) in [("import", words, 0), ("import (ten bits)", wide_words, 1)] {
                let shader = module(&self.context, name, words)?;
                let stage = vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::COMPUTE)
                    .module(shader)
                    .name(c"gnoblin_entry");
                let info = vk::ComputePipelineCreateInfo::default()
                    .stage(stage)
                    .layout(self.layout);
                let made = device.create_compute_pipelines(vk::PipelineCache::null(), &[info], None);
                // A pipeline keeps what it needs of its module.
                device.destroy_shader_module(shader, None);
                let pipeline = made.map_err(|(_, result)| VulkanError::driver("vkCreateComputePipelines", result))?[0];
                if made_into == 0 {
                    self.pipeline = pipeline;
                } else {
                    self.wide_pipeline = pipeline;
                }
            }
        }
        Ok(())
    }

    /// Whether `dmabuf` is taken by this importer rather than the linear path.
    pub(super) fn takes(&self, dmabuf: &Dmabuf) -> bool {
        if !self.support.takes(dmabuf) {
            return false;
        }
        let mut cpu_only = self.cpu_only.borrow_mut();
        cpu_only.retain(|weak| !weak.is_gone());
        !cpu_only.iter().any(|weak| weak.upgrade().as_ref() == Some(dmabuf))
    }

    /// Imports the images of `dmabuf` and lets them go: what the protocol asks before a client may use the buffer. A
    /// linear packed buffer the driver refuses is left to the linear path from then on ([`Importer::takes`] answers
    /// false), so the caller asks that path instead.
    ///
    /// # Errors
    ///
    /// Why the buffer cannot be imported.
    pub(super) fn check(&self, dmabuf: &Dmabuf) -> Result<(), String> {
        let checked = self.planes(dmabuf).map(drop);
        if checked.is_err() {
            self.leave_to_cpu(dmabuf);
        }
        checked
    }

    /// Leaves a linear packed `dmabuf` to the linear path (see `cpu_only` for why that copy exists); any other buffer, a
    /// YUV one included, has no other path and stays refused.
    fn leave_to_cpu(&self, dmabuf: &Dmabuf) {
        let format = dmabuf.format();
        if format.modifier == Modifier::Linear && YuvPlanes::of(format.code).is_none() && layout(format.code).is_some()
        {
            self.cpu_only.borrow_mut().push(dmabuf.weak());
        }
    }

    /// The images of `dmabuf`: one for a packed buffer, the luma and chroma planes of a YUV one.
    fn planes(&self, dmabuf: &Dmabuf) -> Result<(Plane, Option<Plane>), String> {
        if let Some((plane, fault)) = unmappable(dmabuf) {
            return Err(format!("plane {plane}: {fault}"));
        }
        let format = dmabuf.format();
        let modifier: u64 = format.modifier.into();
        let size = dmabuf.size();
        let (width, height) = (size.w.max(1).unsigned_abs(), size.h.max(1).unsigned_abs());
        let layouts: Vec<Layout<'_>> = dmabuf
            .handles()
            .zip(dmabuf.offsets())
            .zip(dmabuf.strides())
            .map(|((fd, offset), stride)| Layout { fd, offset, stride })
            .collect();
        if let Some(packed) = import_layout(format.code) {
            let entry = self
                .support
                .find(format.code, modifier)
                .ok_or_else(|| format!("{format:?} is not imported by this device"))?;
            if layouts.len() != entry.planes as usize {
                return Err(format!("{} planes for a modifier of {}", layouts.len(), entry.planes));
            }
            let image = self.import(Wanted {
                format: packed.format,
                width,
                height,
                modifier,
                opaque: packed.opaque,
                planes: layouts,
                usage: vk::ImageUsageFlags::SAMPLED,
            })?;
            return Ok((image, None));
        }
        let planes = YuvPlanes::of(format.code).ok_or_else(|| format!("{format:?} is not imported by this device"))?;
        if !self.support.takes(dmabuf) {
            return Err(format!("{format:?} is not imported by this device"));
        }
        if layouts.len() != 2 {
            return Err(format!("a two-plane format with {} planes", layouts.len()));
        }
        let (chroma_width, chroma_height) = YuvPlanes::chroma_size(width, height);
        let mut layouts = layouts.into_iter();
        let (Some(luma), Some(chroma)) = (layouts.next(), layouts.next()) else {
            return Err("a two-plane format without its planes".to_owned());
        };
        let wanted = |code: Fourcc, width: u32, height: u32, plane: Layout<'_>| -> Result<Plane, String> {
            let format = plane_format(code).ok_or_else(|| format!("no plane format for {code:?}"))?;
            self.import(Wanted {
                format,
                width,
                height,
                modifier,
                opaque: false,
                planes: vec![plane],
                usage: vk::ImageUsageFlags::SAMPLED,
            })
        };
        let luma = wanted(planes.luma, width, height, luma)?;
        let chroma = wanted(planes.chroma, chroma_width, chroma_height, chroma)?;
        Ok((luma, Some(chroma)))
    }

    /// The modifiers a scan-out buffer of `fourcc` may have to be written on the GPU.
    pub(super) fn scanout_modifiers(&self, fourcc: Fourcc) -> Vec<Modifier> {
        self.support.scanout_modifiers(fourcc)
    }

    /// Every format and modifier pair a buffer may have to be written on the GPU.
    pub(super) fn written_formats(&self) -> Vec<Format> {
        self.support.written_formats()
    }

    /// Whether a buffer of `format` is written on the GPU ([`Importer::scanout`]).
    pub(super) fn writes(&self, format: Format) -> bool {
        self.support
            .scanout
            .iter()
            .any(|entry| entry.fourcc == format.code && Modifier::from(entry.modifier) == format.modifier)
    }

    /// `dmabuf`, a scan-out buffer, as an image a blit writes (`scanout.rs`).
    ///
    /// # Errors
    ///
    /// Why the buffer cannot be imported: a format or modifier the device does not write, or the driver's refusal.
    pub(super) fn scanout(&self, dmabuf: &Dmabuf) -> Result<Plane, String> {
        if let Some((plane, fault)) = unmappable(dmabuf) {
            return Err(format!("plane {plane}: {fault}"));
        }
        let format = dmabuf.format();
        let modifier: u64 = format.modifier.into();
        let entry = self
            .support
            .scanout
            .iter()
            .find(|entry| entry.fourcc == format.code && entry.modifier == modifier)
            .ok_or_else(|| format!("{format:?} is not written by this device"))?;
        let layouts: Vec<Layout<'_>> = dmabuf
            .handles()
            .zip(dmabuf.offsets())
            .zip(dmabuf.strides())
            .map(|((fd, offset), stride)| Layout { fd, offset, stride })
            .collect();
        if layouts.len() != entry.planes as usize {
            return Err(format!("{} planes for a modifier of {}", layouts.len(), entry.planes));
        }
        let packed = import_layout(format.code).ok_or_else(|| format!("{format:?} has no layout"))?;
        let size = dmabuf.size();
        self.import(Wanted {
            format: packed.format,
            width: size.w.max(1).unsigned_abs(),
            height: size.h.max(1).unsigned_abs(),
            modifier,
            opaque: packed.opaque,
            planes: layouts,
            usage: vk::ImageUsageFlags::TRANSFER_DST,
        })
    }

    /// One image over a client's memory.
    fn import(&self, wanted: Wanted<'_>) -> Result<Plane, String> {
        let first = wanted.planes.first().ok_or("an image with no plane")?;
        let identity = |fd: BorrowedFd<'_>| rustix::fs::fstat(fd).map(|stat| (stat.st_dev, stat.st_ino));
        let buffer = identity(first.fd).map_err(|error| format!("the plane cannot be described: {error}"))?;
        if wanted
            .planes
            .iter()
            .any(|plane| identity(plane.fd).ok() != Some(buffer))
        {
            return Err("the planes are not one dma-buf".to_owned());
        }
        let layouts: Vec<vk::SubresourceLayout> = wanted
            .planes
            .iter()
            .map(|plane| vk::SubresourceLayout {
                offset: u64::from(plane.offset),
                size: 0,
                row_pitch: u64::from(plane.stride),
                array_pitch: 0,
                depth_pitch: 0,
            })
            .collect();
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(wanted.modifier)
            .plane_layouts(&layouts);
        let mut external =
            vk::ExternalMemoryImageCreateInfo::default().handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(wanted.format)
            .extent(vk::Extent3D {
                width: wanted.width,
                height: wanted.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(wanted.usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external)
            .push_next(&mut explicit);
        let device = &self.context.device;
        // SAFETY: `info` describes a 2D image of a format and modifier the driver listed for import; it lives until the
        // call returns.
        let image = unsafe { device.create_image(&info, None) }
            .map_err(|result| format!("vkCreateImage refused the buffer: {result:?}"))?;
        let memory = match self.bind(image, first.fd) {
            Ok(memory) => memory,
            Err(error) => {
                // SAFETY: the image is unused and has no memory.
                unsafe { device.destroy_image(image, None) };
                return Err(error);
            }
        };
        if !wanted.usage.contains(vk::ImageUsageFlags::SAMPLED) {
            // A blit's destination has no view: a view needs a usage it could be bound for.
            return Ok(Plane {
                context: Rc::clone(&self.context),
                image,
                memory,
                view: vk::ImageView::null(),
            });
        }
        let alpha = if wanted.opaque {
            vk::ComponentSwizzle::ONE
        } else {
            vk::ComponentSwizzle::IDENTITY
        };
        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(wanted.format)
            .components(vk::ComponentMapping {
                r: vk::ComponentSwizzle::IDENTITY,
                g: vk::ComponentSwizzle::IDENTITY,
                b: vk::ComponentSwizzle::IDENTITY,
                a: alpha,
            })
            .subresource_range(colour_range());
        // SAFETY: the image has its memory bound.
        match unsafe { device.create_image_view(&view_info, None) } {
            Ok(view) => Ok(Plane {
                context: Rc::clone(&self.context),
                image,
                memory,
                view,
            }),
            Err(result) => {
                // SAFETY: neither handle is in use.
                unsafe {
                    device.destroy_image(image, None);
                    device.free_memory(memory, None);
                }
                Err(format!("vkCreateImageView failed with {result:?}"))
            }
        }
    }

    /// Imports the dma-buf `fd` as dedicated memory for `image` and binds it.
    fn bind(&self, image: vk::Image, fd: BorrowedFd<'_>) -> Result<vk::DeviceMemory, String> {
        let device = &self.context.device;
        let owned = fd
            .try_clone_to_owned()
            .map_err(|error| format!("the plane's descriptor could not be duplicated: {error}"))?;
        let mut properties = vk::MemoryFdPropertiesKHR::default();
        // SAFETY: a plain query of a descriptor this function owns.
        unsafe {
            self.memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                owned.as_raw_fd(),
                &mut properties,
            )
        }
        .map_err(|result| format!("the driver cannot import the dma-buf: {result:?}"))?;
        // SAFETY: the image was made on this device and has no memory yet.
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let types = requirements.memory_type_bits & properties.memory_type_bits;
        if types == 0 {
            return Err("no memory type takes both the image and the dma-buf".to_owned());
        }
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(owned.as_raw_fd());
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(types.trailing_zeros())
            .push_next(&mut import)
            .push_next(&mut dedicated);
        // SAFETY: the descriptor is a dma-buf this function owns; on success the driver owns it, so it is not closed here.
        let memory = unsafe { device.allocate_memory(&info, None) }
            .map_err(|result| format!("vkAllocateMemory refused the dma-buf: {result:?}"))?;
        let _owned_by_the_driver = owned.into_raw_fd();
        // SAFETY: the memory was made for this image, which has none bound.
        if let Err(result) = unsafe { device.bind_image_memory(image, memory, 0) } {
            // SAFETY: the memory is bound to nothing.
            unsafe { device.free_memory(memory, None) };
            return Err(format!("vkBindImageMemory failed with {result:?}"));
        }
        Ok(memory)
    }

    /// The format the import pass writes the texture of a buffer of `fourcc` in: as wide as the buffer, eight bits
    /// ([`TARGET_FORMAT`]) for an eight-bit one.
    pub(super) fn texture_format(&self, fourcc: Fourcc) -> vk::Format {
        if wide(fourcc) { self.wide_format } else { TARGET_FORMAT }
    }

    /// Writes `target`, a storage image of `dmabuf`'s size in [`Importer::texture_format`] that is in
    /// `SHADER_READ_ONLY_OPTIMAL` (or holds nothing yet, when `fresh`), from `dmabuf` on the GPU, and waits for it.
    /// `target` is left ready to sample.
    ///
    /// # Errors
    ///
    /// Why the buffer was not imported, or the driver's result of the pass (a lost device).
    pub(super) fn convert(&mut self, dmabuf: &ClientDmabuf, target: &VkImage, fresh: bool) -> Result<(), String> {
        let (luma, chroma) = self.planes(dmabuf).inspect_err(|_| self.leave_to_cpu(dmabuf))?;
        let size = dmabuf.size();
        let (width, height) = (size.w.max(1).unsigned_abs(), size.h.max(1).unsigned_abs());
        let planes = YuvPlanes::of(dmabuf.format().code);
        let matrix = planes.map_or([[0.0; 4]; 3], |planes| dmabuf.encoding.matrix(planes));
        let [across, down] = YuvPlanes::chroma_scale(width, height);
        let block: Vec<u8> = matrix
            .iter()
            .flatten()
            .chain(&[width as f32, height as f32, across, down])
            .chain(&[
                f32::from(u8::from(chroma.is_some())),
                f32::from(u8::from(dmabuf.y_inverted())),
                0.0,
                0.0,
            ])
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        self.uniform.write(0, &block);
        self.run(&luma, chroma.as_ref().unwrap_or(&luma), target, fresh)
            .map_err(|result| format!("the import pass failed with {result:?}"))?;
        RenderCounters::add(&self.context.memory.counters.uploads, 1);
        Ok(())
    }

    /// Records, submits and waits for the pass over `luma` and `chroma` (the same image for a packed buffer) into
    /// `target`.
    fn run(&mut self, luma: &Plane, chroma: &Plane, target: &VkImage, fresh: bool) -> Result<(), vk::Result> {
        let device = &self.context.device;
        let family = self.context.family;
        // SAFETY: the pool, set, buffer and fence are this importer's and idle (the last pass was waited for); every
        // structure handed to the driver lives until the call returns; the images are alive until this returns.
        unsafe {
            device.reset_descriptor_pool(self.descriptors, vk::DescriptorPoolResetFlags::empty())?;
            let layouts = [self.set_layout];
            let set = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.descriptors)
                    .set_layouts(&layouts),
            )?[0];
            let block = [vk::DescriptorBufferInfo {
                buffer: self.uniform.raw(),
                offset: 0,
                range: BLOCK_BYTES as u64,
            }];
            let sampled = |view: vk::ImageView| {
                [vk::DescriptorImageInfo {
                    sampler: vk::Sampler::null(),
                    image_view: view,
                    image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                }]
            };
            let luma_info = sampled(luma.view);
            let chroma_info = sampled(chroma.view);
            let sampler = [vk::DescriptorImageInfo {
                sampler: self.sampler,
                image_view: vk::ImageView::null(),
                image_layout: vk::ImageLayout::UNDEFINED,
            }];
            let out = [vk::DescriptorImageInfo {
                sampler: vk::Sampler::null(),
                image_view: target.view(),
                image_layout: vk::ImageLayout::GENERAL,
            }];
            let write = |binding: u32, kind: vk::DescriptorType| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .descriptor_type(kind)
            };
            let writes = [
                write(0, vk::DescriptorType::UNIFORM_BUFFER).buffer_info(&block),
                write(1, vk::DescriptorType::SAMPLED_IMAGE).image_info(&luma_info),
                write(2, vk::DescriptorType::SAMPLED_IMAGE).image_info(&chroma_info),
                write(3, vk::DescriptorType::SAMPLER).image_info(&sampler),
                write(4, vk::DescriptorType::STORAGE_IMAGE).image_info(&out),
            ];
            device.update_descriptor_sets(&writes, &[]);

            device.reset_command_buffer(self.cmd, vk::CommandBufferResetFlags::empty())?;
            device.begin_command_buffer(
                self.cmd,
                &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let mut acquire: Vec<vk::ImageMemoryBarrier<'_>> = Vec::with_capacity(3);
            for image in planes_of(luma, chroma) {
                // The client's memory comes from outside the device: acquired from the foreign queue family, with the
                // contents it has (`GENERAL` keeps them).
                acquire.push(
                    vk::ImageMemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::empty())
                        .dst_access_mask(vk::AccessFlags::SHADER_READ)
                        .old_layout(vk::ImageLayout::GENERAL)
                        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                        .dst_queue_family_index(family)
                        .image(image)
                        .subresource_range(colour_range()),
                );
            }
            // The texture may be sampled by a frame still in flight: the write waits for every earlier read.
            acquire.push(
                vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::empty())
                    .dst_access_mask(vk::AccessFlags::SHADER_WRITE)
                    .old_layout(if fresh {
                        vk::ImageLayout::UNDEFINED
                    } else {
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                    })
                    .new_layout(vk::ImageLayout::GENERAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(target.raw())
                    .subresource_range(colour_range()),
            );
            device.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &acquire,
            );
            // A texture as wide as a ten-bit buffer is written by the pass that stores that format.
            let pipeline = if target.format() == self.wide_format {
                self.wide_pipeline
            } else {
                self.pipeline
            };
            device.cmd_bind_pipeline(self.cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
            device.cmd_bind_descriptor_sets(self.cmd, vk::PipelineBindPoint::COMPUTE, self.layout, 0, &[set], &[]);
            device.cmd_dispatch(self.cmd, target.width().div_ceil(8), target.height().div_ceil(8), 1);
            let mut release: Vec<vk::ImageMemoryBarrier<'_>> = Vec::with_capacity(3);
            release.push(
                vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ)
                    .old_layout(vk::ImageLayout::GENERAL)
                    .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(target.raw())
                    .subresource_range(colour_range()),
            );
            for image in planes_of(luma, chroma) {
                release.push(
                    vk::ImageMemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::empty())
                        .dst_access_mask(vk::AccessFlags::empty())
                        .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .new_layout(vk::ImageLayout::GENERAL)
                        .src_queue_family_index(family)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                        .image(image)
                        .subresource_range(colour_range()),
                );
            }
            device.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &release,
            );
            device.end_command_buffer(self.cmd)?;
            let buffers = [self.cmd];
            let submit = vk::SubmitInfo::default().command_buffers(&buffers);
            device.queue_submit(self.context.queue, &[submit], self.fence)?;
            RenderCounters::add(&self.context.memory.counters.submits, 1);
            let nanoseconds = u64::try_from(WAIT_TIMEOUT.as_nanos()).unwrap_or(u64::MAX);
            // A pass that does not finish leaves the fence pending, which must not be reset: the device is treated as
            // lost by the frame that follows.
            device.wait_for_fences(&[self.fence], true, nanoseconds)?;
            device.reset_fences(&[self.fence])
        }
    }
}

/// The distinct images of a pass: one for a packed buffer, whose image is bound twice, two for a YUV one.
fn planes_of(luma: &Plane, chroma: &Plane) -> Vec<vk::Image> {
    if luma.image == chroma.image {
        vec![luma.image]
    } else {
        vec![luma.image, chroma.image]
    }
}

impl Drop for Importer {
    fn drop(&mut self) {
        let device = &self.context.device;
        // SAFETY: every pass was waited for, so nothing below is in use; a null handle (a creation that failed part way)
        // is ignored by the driver.
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline(self.wide_pipeline, None);
            device.destroy_sampler(self.sampler, None);
            device.destroy_descriptor_pool(self.descriptors, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
            device.destroy_fence(self.fence, None);
            device.destroy_command_pool(self.pool, None);
        }
    }
}

/// The texture format of a buffer of more than eight bits a channel on `context`'s device, with its WGSL storage format:
/// `A2B10G10R10` (`rgb10a2unorm`) where the device samples, filters and stores to it in optimal tiling, and half floats
/// (`rgba16float`, which every device stores to) elsewhere.
fn wide_texture(context: &VkContext) -> (vk::Format, &'static str) {
    let needs = vk::FormatFeatureFlags::SAMPLED_IMAGE
        | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
        | vk::FormatFeatureFlags::STORAGE_IMAGE;
    // SAFETY: the physical device belongs to this instance.
    let features = unsafe {
        context
            .instance()
            .get_physical_device_format_properties(context.physical, vk::Format::A2B10G10R10_UNORM_PACK32)
    }
    .optimal_tiling_features;
    if features.contains(needs) {
        (vk::Format::A2B10G10R10_UNORM_PACK32, "rgb10a2unorm")
    } else {
        (vk::Format::R16G16B16A16_SFLOAT, "rgba16float")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuv_is_offered_only_in_modifiers_both_planes_import_as_one_plane() {
        let entry = |fourcc, modifier, planes| Importable {
            fourcc,
            modifier,
            planes,
        };
        let support = ImportSupport::of(vec![
            entry(Fourcc::Argb8888, 0, 1),
            entry(Fourcc::Argb8888, 7, 2),
            entry(Fourcc::R8, 0, 1),
            entry(Fourcc::Gr88, 0, 1),
            entry(Fourcc::R8, 5, 1),
            entry(Fourcc::R16, 0, 1),
            entry(Fourcc::R8, 9, 2),
            entry(Fourcc::Gr88, 9, 2),
        ]);
        let formats = support.formats();
        let has = |code, modifier: u64| {
            formats.contains(&Format {
                code,
                modifier: Modifier::from(modifier),
            })
        };
        assert!(
            has(Fourcc::Argb8888, 0) && has(Fourcc::Argb8888, 7),
            "packed, in every modifier"
        );
        assert!(has(Fourcc::Nv12, 0), "NV12 where both planes import");
        assert!(!has(Fourcc::Nv12, 5), "not where the chroma plane does not");
        assert!(!has(Fourcc::Nv12, 9), "nor where a plane needs metadata planes");
        assert!(!has(Fourcc::P010, 0), "not P010 without its chroma plane");
        assert!(!has(Fourcc::R8, 0), "a plane format is never offered on its own");
    }
}
