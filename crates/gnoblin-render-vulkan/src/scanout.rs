#![allow(unsafe_code)]
//! Scan-out on the GPU (design decision 2): a DRM output's buffer imported as an image the renderer writes.
//!
//! The DRM backend allocates its scan-out buffers with GBM in a modifier this device writes ([`Vulkan::scanout_modifiers`]:
//! a blit destination the driver imports from a dma-buf, tiled where the plane takes it), and each is imported once as
//! an image over that memory ([`Vulkan::import_scanout`]). A flip then writes the rectangles the buffer missed with a
//! blit from the output's target ([`Vulkan::write_scanout`]); a supersampled or turned output is averaged down and turned
//! into the renderer's shown image first, by the same pass a capture uses. Nothing is read back to the CPU: the write is
//! a submission like a frame's, and the flip waits for it through the `sync_file` it returns, which the kernel takes as
//! the plane's `IN_FENCE_FD`.
//!
//! The blit converts the target's red-first pixels into the buffer's blue-first ones (`XRGB8888` is `B8G8R8A8` in
//! Vulkan's terms), which a raw copy could not. An HDR output's buffer is `XRGB2101010` (`A2R10G10B10`) and is written
//! from its HDR10 signal (`colour.rs`) the same way: the frame's own signal, or for a supersampled or turned output the
//! shown image's, averaged in the working space and encoded after.
//!
//! # Failure modes
//!
//! 1. **A buffer the device cannot write is allocated, and the output shows nothing.** Only modifiers the driver lists
//!    with `BLIT_DST` for the format and imports a dma-buf of for a transfer are offered, and a buffer is imported when it
//!    is allocated, so a refusal is known before the first flip ([`Vulkan::import_scanout`]).
//! 2. **The kernel scans out a buffer the GPU is still writing.** The write signals a semaphore exported as a
//!    `sync_file`; a device that cannot export one has the call wait for the write instead, and the caller gets no fence
//!    ([`Signal`]).
//! 3. **Ownership of the buffer's memory is not handed over.** The image is acquired from `VK_QUEUE_FAMILY_FOREIGN_EXT`
//!    in `GENERAL` (which keeps what the buffer held outside the rectangles written) and released back to it after the
//!    blit, as the extension asks.
//! 4. **A buffer is destroyed under a write in flight.** [`ScanoutBuffer`]'s drop waits for every submission made so far.

use std::os::fd::{FromRawFd as _, OwnedFd, RawFd};
use std::rc::Rc;

use ash::vk;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Fourcc, Modifier};

use gnoblin_render_frame::error::RenderError;
use gnoblin_types::{Orientation, Rect, Size};

use super::Vulkan;
use super::context::VkContext;
use super::import::Plane;
use super::memory::colour_range;
use super::textures::colour_layers;
use crate::log;

/// A scan-out buffer imported as an image the renderer writes on the GPU ([`Vulkan::import_scanout`]).
pub struct ScanoutBuffer {
    context: Rc<VkContext>,
    plane: Option<Plane>,
    size: Size,
}

impl ScanoutBuffer {
    /// The buffer's size in pixels.
    #[must_use]
    pub fn size(&self) -> Size {
        self.size
    }

    fn image(&self) -> vk::Image {
        self.plane.as_ref().map_or(vk::Image::null(), |plane| plane.image)
    }
}

impl std::fmt::Debug for ScanoutBuffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScanoutBuffer")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Drop for ScanoutBuffer {
    fn drop(&mut self) {
        // A write may be in flight: the image goes when every submission made so far has finished. A wait that fails is
        // a lost device, whose work never runs again.
        let _ = self.context.wait(self.context.timeline.submitted());
        drop(self.plane.take());
    }
}

/// The binary semaphore a scan-out write signals and the flip waits on, exported as a `sync_file`.
#[derive(Default)]
pub(super) enum Signal {
    /// Not asked for yet.
    #[default]
    Untried,
    /// The device cannot export a semaphore as a `sync_file`: a write is waited for on the CPU.
    Unavailable,
    Ready(Exportable),
}

/// A semaphore made exportable as a `sync_file`, and the functions that export it.
pub(super) struct Exportable {
    context: Rc<VkContext>,
    semaphore: vk::Semaphore,
    functions: ash::khr::external_semaphore_fd::Device,
}

impl Exportable {
    /// The semaphore, when the device exports one as a `sync_file`.
    fn new(context: &Rc<VkContext>) -> Option<Self> {
        if !context.has_extension(c"VK_KHR_external_semaphore_fd") {
            return None;
        }
        let info = vk::PhysicalDeviceExternalSemaphoreInfo::default()
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let mut properties = vk::ExternalSemaphoreProperties::default();
        // SAFETY: a plain query of the physical device the context was made on.
        unsafe {
            context.instance().get_physical_device_external_semaphore_properties(
                context.physical,
                &info,
                &mut properties,
            );
        }
        if !properties
            .external_semaphore_features
            .contains(vk::ExternalSemaphoreFeatureFlags::EXPORTABLE)
        {
            return None;
        }
        let mut export =
            vk::ExportSemaphoreCreateInfo::default().handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: a binary semaphore on this device, exportable as the driver said it can.
        let semaphore = unsafe {
            context
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default().push_next(&mut export), None)
        }
        .ok()?;
        Some(Self {
            context: Rc::clone(context),
            semaphore,
            functions: ash::khr::external_semaphore_fd::Device::new(context.instance(), &context.device),
        })
    }

    /// The `sync_file` of the semaphore's pending signal, which leaves the semaphore unsignalled for the next write.
    /// `None` when the driver says it has signalled already (it may answer -1 then).
    fn export(&self) -> Result<Option<OwnedFd>, vk::Result> {
        let info = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(self.semaphore)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: the semaphore was made exportable as a sync_file and a submission that signals it was just made.
        let fd: RawFd = unsafe { self.functions.get_semaphore_fd(&info) }?;
        if fd < 0 {
            return Ok(None);
        }
        // SAFETY: on success the driver made a new descriptor and handed its ownership to this process.
        Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
    }
}

impl Drop for Exportable {
    fn drop(&mut self) {
        let _ = self.context.wait(self.context.timeline.submitted());
        // SAFETY: every submission that signalled it has finished.
        unsafe { self.context.device.destroy_semaphore(self.semaphore, None) };
    }
}

impl Vulkan {
    /// The modifiers a scan-out buffer of `fourcc` may be allocated in to be written on the GPU
    /// ([`Vulkan::import_scanout`]). Empty on a device without modifier import (lavapipe 22): the DRM backend writes a
    /// LINEAR buffer through a mapping there.
    #[must_use]
    pub fn scanout_modifiers(&self, fourcc: Fourcc) -> Vec<Modifier> {
        self.device
            .importer
            .borrow()
            .as_ref()
            .map_or_else(Vec::new, |importer| importer.scanout_modifiers(fourcc))
    }

    /// `dmabuf`, a scan-out buffer allocated in one of [`Vulkan::scanout_modifiers`], as an image this renderer writes.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a buffer the device does not write (logged with the reason).
    pub fn import_scanout(&self, dmabuf: &Dmabuf) -> Result<ScanoutBuffer, RenderError> {
        let importer = self.device.importer.borrow();
        let plane = importer
            .as_ref()
            .ok_or_else(|| "the device imports no dmabuf as an image".to_owned())
            .and_then(|importer| importer.scanout(dmabuf))
            .map_err(|error| {
                log::warn!(area = "render", %error, format = ?dmabuf.format(), "a scan-out buffer cannot be written on the GPU");
                RenderError::Unsupported
            })?;
        let size = dmabuf.size();
        Ok(ScanoutBuffer {
            context: Rc::clone(&self.device.context),
            plane: Some(plane),
            size: Size::new(size.w.max(1).unsigned_abs(), size.h.max(1).unsigned_abs()),
        })
    }

    /// Writes `rects` (the buffer's pixels) of the output's picture into `buffer` on the GPU: the target itself when it
    /// is the buffer's size and the output is upright, and otherwise the target averaged down to the buffer and turned
    /// by `orientation` as a panel turned that way shows it.
    ///
    /// Returns the `sync_file` that signals when the write has finished, which the flip hands the kernel as
    /// `IN_FENCE_FD`; `None` when the write has already finished (the device exports no `sync_file`, so the call waited
    /// for it) or there was nothing to write.
    ///
    /// # Errors
    ///
    /// [`RenderError::Lost`] when the device is gone and [`RenderError::Failed`] when the driver refuses the write.
    pub fn write_scanout(
        &mut self,
        buffer: &ScanoutBuffer,
        rects: &[Rect],
        orientation: Orientation,
    ) -> Result<Option<OwnedFd>, RenderError> {
        if self.is_lost() {
            return Err(RenderError::Lost);
        }
        let bounds = Rect::new(0, 0, buffer.size.width, buffer.size.height);
        let regions: Vec<vk::ImageBlit> = rects
            .iter()
            .filter_map(|rect| rect.intersection(bounds))
            .filter(|rect| !rect.is_empty())
            .map(|rect| {
                let corners = [
                    vk::Offset3D {
                        x: rect.x,
                        y: rect.y,
                        z: 0,
                    },
                    vk::Offset3D {
                        x: rect.x + rect.width as i32,
                        y: rect.y + rect.height as i32,
                        z: 1,
                    },
                ];
                vk::ImageBlit {
                    src_subresource: colour_layers(),
                    src_offsets: corners,
                    dst_subresource: colour_layers(),
                    dst_offsets: corners,
                }
            })
            .collect();
        if regions.is_empty() {
            return Ok(None);
        }
        if matches!(self.scanout_signal, Signal::Untried) {
            self.scanout_signal = Exportable::new(&self.device.context).map_or(Signal::Unavailable, Signal::Ready);
            if matches!(self.scanout_signal, Signal::Unavailable) {
                log::info!(
                    area = "render",
                    "the Vulkan device exports no sync_file, so each scan-out write is waited for before its flip"
                );
            }
        }
        let written = self.blit_into(buffer, &regions, orientation);
        self.collect();
        let value = written.map_err(|result| self.fail(result))?;
        self.trim();
        match &self.scanout_signal {
            Signal::Ready(exportable) => exportable.export().map_err(|result| self.fail(result)),
            _ => {
                self.device.context.wait(value).map_err(|result| self.fail(result))?;
                Ok(None)
            }
        }
    }

    /// Records and submits the blits of `regions` from the picture into `buffer`, and says the submission's timeline
    /// value.
    fn blit_into(
        &mut self,
        buffer: &ScanoutBuffer,
        regions: &[vk::ImageBlit],
        orientation: Orientation,
    ) -> Result<u64, vk::Result> {
        let upright = self.physical == buffer.size && orientation == Orientation::Normal;
        let picture = if upright {
            self.target.image.raw()
        } else {
            self.average_into_shown(buffer.size, orientation)?
        };
        self.active = self.ring.acquire();
        self.ring.slot_mut(self.active).begin()?;
        // An HDR output's buffer carries its HDR10 signal (a ten-bit buffer, `XRGB2101010`): the frame's own, encoded at
        // the end of each frame, or the shown picture's, encoded here after it was averaged in the working space.
        let signal = match (self.hdr.is_some(), upright) {
            (false, _) => None,
            (true, true) => Some(self.signal.as_ref().ok_or(vk::Result::ERROR_UNKNOWN)?.image.raw()),
            (true, false) => self.record_shown_signal(buffer.size)?,
        };
        let context = Rc::clone(&self.device.context);
        let device = &context.device;
        let family = context.family;
        let cmd = self.slot().cmd;
        let image = buffer.image();
        // The picture rests as a colour attachment (the target, or the shown image the pass drew), a signal in `GENERAL`;
        // the buffer's memory comes from outside the device, acquired with what it holds.
        let (source, source_layout) = match signal {
            Some(signal) => (signal, vk::ImageLayout::GENERAL),
            None => (picture, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
        };
        let source_take = match signal {
            Some(_) => vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_READ)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL),
            None => vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
        };
        let take = [
            source_take
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(source)
                .subresource_range(colour_range()),
            vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .dst_queue_family_index(family)
                .image(image)
                .subresource_range(colour_range()),
        ];
        let source_give = match signal {
            // The next frame's encode waits for this read before it writes the signal again.
            Some(_) => vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_READ)
                .dst_access_mask(vk::AccessFlags::empty())
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL),
            None => vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_READ)
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
        };
        let give = [
            source_give
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(source)
                .subresource_range(colour_range()),
            vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::empty())
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .image(image)
                .subresource_range(colour_range()),
        ];
        // SAFETY: the command buffer is recording; both images belong to this device and are alive until the submission
        // finishes (the buffer's drop waits for it); the barriers put each in the layout its blit names.
        unsafe {
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &take,
            );
            device.cmd_blit_image(
                cmd,
                source,
                source_layout,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                regions,
                vk::Filter::NEAREST,
            );
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &give,
            );
        }
        let extra = match &self.scanout_signal {
            Signal::Ready(exportable) => Some(exportable.semaphore),
            _ => None,
        };
        self.ring.slot_mut(self.active).submit_signalling(extra)
    }
}
