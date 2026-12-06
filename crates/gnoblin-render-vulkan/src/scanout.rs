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
//!
//! # The same write for a buffer another process reads
//!
//! A nested session's buffer for its host, and a capture client's, are written the same way
//! ([`Vulkan::copy_frame_on_gpu`], which `capture.rs` calls for a buffer the device writes): imported once while the
//! buffer lives, a blit of the region from the target, and the write's `sync_file` put into the buffer with
//! `DMA_BUF_IOCTL_IMPORT_SYNC_FILE`, so the reader's GPU waits for it and the CPU does not. Before the write, the
//! buffer's last readers are waited for ([`wait_for_readers`]): a reader gives a buffer back once its own reads are
//! queued, not done.

use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::rc::Rc;
use std::time::Duration;

use ash::vk;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Fourcc, Modifier};

use gnoblin_render_frame::error::RenderError;
use gnoblin_types::{Orientation, Point, Rect, Size};

use super::Vulkan;
use super::context::VkContext;
use super::external::{SYNC_WRITE, import_sync_file, wait_for_readers};
use super::import::Plane;
use super::memory::{VkImage, colour_range};
use super::textures::colour_layers;
use crate::log;

/// How long a write waits for a buffer's last readers before it writes anyway: a reader's GPU that has not finished
/// within it is stuck, and a torn frame is better than a stuck session.
const READERS_TIMEOUT: Duration = Duration::from_millis(100);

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
        self.prepare_signal();
        let written = self.blit_into(buffer, &regions, orientation);
        self.finish_write(written)
    }

    /// Makes the semaphore a write signals for its reader, once: the first write asks whether the device exports one.
    fn prepare_signal(&mut self) {
        if matches!(self.scanout_signal, Signal::Untried) {
            self.scanout_signal = Exportable::new(&self.device.context).map_or(Signal::Unavailable, Signal::Ready);
            if matches!(self.scanout_signal, Signal::Unavailable) {
                log::info!(
                    area = "render",
                    "the Vulkan device exports no sync_file, so each write into a dmabuf is waited for before it is handed on"
                );
            }
        }
    }

    /// After a write's submission: its `sync_file`, or `None` once the call has waited for it (a device that exports
    /// none).
    fn finish_write(&mut self, written: Result<u64, vk::Result>) -> Result<Option<OwnedFd>, RenderError> {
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

    /// Copies `region` of the frame last drawn into `dmabuf` on the GPU: buffer pixel `(x, y)` is output pixel
    /// `(from.x + x, from.y + y)`, and what does not fit both is not written. Without `with_cursor`, the pixels the cursor
    /// covers are blitted back over it from what the frame saved before drawing it ([`Vulkan::cursor_under`]), in the
    /// same submission. The buffer is imported once and kept while it lives ([`Vulkan::writes_on_gpu`] says which buffers
    /// can be). The write's `sync_file` is put into the buffer for its readers to wait on
    /// (`DMA_BUF_IOCTL_IMPORT_SYNC_FILE`), so the call returns with the copy queued, not done; a kernel or device that
    /// cannot hand a fence on has the call wait for it instead.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unsupported`] for a buffer the driver refuses to import, [`RenderError::Lost`] when the device is
    /// gone and [`RenderError::Failed`] when the driver refuses the copy.
    pub(super) fn copy_frame_on_gpu(
        &mut self,
        dmabuf: &Dmabuf,
        region: Rect,
        from: Point,
        with_cursor: bool,
    ) -> Result<(), RenderError> {
        if self.is_lost() {
            return Err(RenderError::Lost);
        }
        let size = dmabuf.size();
        let buffer_size = Size::new(size.w.max(0).unsigned_abs(), size.h.max(0).unsigned_abs());
        let Some(blit) = frame_blit(region, from, self.physical, buffer_size, dmabuf.y_inverted()) else {
            return Ok(());
        };
        let regions = [blit];
        let under = if with_cursor {
            None
        } else {
            self.cursor_under_copy(region, from, buffer_size, dmabuf.y_inverted())
                .map_err(|result| self.fail(result))?
        };
        self.gpu_copies.retain(|(weak, _)| !weak.is_gone());
        let known = self
            .gpu_copies
            .iter()
            .find(|(weak, _)| weak.upgrade().as_ref() == Some(dmabuf))
            .map(|(_, buffer)| buffer.image());
        let image = match known {
            Some(image) => image,
            None => {
                let buffer = self.import_scanout(dmabuf)?;
                let image = buffer.image();
                self.gpu_copies.push((dmabuf.weak(), buffer));
                image
            }
        };
        let Some(plane) = dmabuf.handles().next() else {
            return Err(RenderError::Unsupported);
        };
        // The reader that last had the buffer (the host, a capture client) gave it back, but its GPU may still read it.
        if let Err(error) = wait_for_readers(plane, READERS_TIMEOUT) {
            log::debug!(area = "render", %error, "a dmabuf's readers were not waited for before it was written");
        }
        self.prepare_signal();
        let picture = self.target.image.raw();
        self.active = self.ring.acquire();
        let written = match self.ring.slot_mut(self.active).begin() {
            Ok(()) => self.record_blit(image, picture, None, &regions, under.as_ref()),
            Err(result) => Err(result),
        };
        let value = written.as_ref().copied().ok();
        let Some(fence) = self.finish_write(written)? else {
            return Ok(());
        };
        if let Err(error) = import_sync_file(plane, fence.as_fd(), SYNC_WRITE) {
            log::debug!(area = "render", %error, "a dmabuf takes no fence, so its write is waited for");
            if let Some(value) = value {
                self.device.context.wait(value).map_err(|result| self.fail(result))?;
            }
        }
        Ok(())
    }

    /// What puts the pixels under the cursor back into a buffer written from `region` of the frame at `from`: the saved
    /// pixels, the image they are copied into on the way (made, or made larger, here) and the blit from it. `None` when
    /// the last frame drew no cursor or it lies outside what is copied.
    fn cursor_under_copy(
        &mut self,
        region: Rect,
        from: Point,
        buffer: Size,
        inverted: bool,
    ) -> Result<Option<UnderCopy>, vk::Result> {
        let (Some(rect), Some(saved)) = (self.cursor_under.rect, self.cursor_under.buffer.as_ref()) else {
            return Ok(None);
        };
        let saved = saved.raw();
        let Some(blit) = under_blit(rect, region, from, self.physical, buffer, inverted) else {
            return Ok(None);
        };
        let format = self.drawing.passes.format;
        let held = self
            .cursor_under_image
            .as_ref()
            .map(|image| (image.width(), image.height(), image.format()));
        if !held.is_some_and(|(width, height, held)| width >= rect.width && height >= rect.height && held == format) {
            let (width, height) = held.map_or((rect.width, rect.height), |(width, height, _)| {
                (width.max(rect.width), height.max(rect.height))
            });
            let made = VkImage::new(
                &self.device.context,
                width,
                height,
                format,
                // `SAMPLED` only because every image here has a view; nothing samples it.
                vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED,
                false,
            )?;
            if let Some(old) = self.cursor_under_image.replace(made) {
                // A copy in flight may still read the old one.
                let submitted = self.device.context.timeline.submitted();
                self.device.retire.borrow_mut().push(submitted, old);
            }
        }
        let image = self.cursor_under_image.as_ref().ok_or(vk::Result::ERROR_UNKNOWN)?.raw();
        Ok(Some(UnderCopy {
            saved,
            image,
            size: Size::new(rect.width, rect.height),
            blit,
        }))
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
        self.record_blit(buffer.image(), picture, signal, regions, None)
    }

    /// Records the blits of `regions` from `picture` (or an HDR output's `signal`) into `image`, memory from outside the
    /// device, then `under`'s pixels over the cursor, in the slot being recorded, submits it and says the submission's
    /// timeline value.
    fn record_blit(
        &mut self,
        image: vk::Image,
        picture: vk::Image,
        signal: Option<vk::Image>,
        regions: &[vk::ImageBlit],
        under: Option<&UnderCopy>,
    ) -> Result<u64, vk::Result> {
        let context = Rc::clone(&self.device.context);
        let device = &context.device;
        let family = context.family;
        let cmd = self.slot().cmd;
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
            if let Some(under) = under {
                record_under(device, cmd, under, image);
            }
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

/// What a copy without the cursor blits over it: the saved pixels under it (`saved`, packed rows of `size`, the target's
/// format), the image they are copied into first (at least `size`) and the blit from that image into the buffer.
struct UnderCopy {
    saved: vk::Buffer,
    image: vk::Image,
    size: Size,
    blit: vk::ImageBlit,
}

/// Records, after the frame's blit into `buffer` (in `TRANSFER_DST_OPTIMAL`), the copy of `under`'s saved pixels into its
/// image and the blit of them over the cursor. The saved pixels were written by a copy of an earlier submission on this
/// queue, and the frame's blit wrote where this one writes: one memory barrier orders both.
fn record_under(device: &ash::Device, cmd: vk::CommandBuffer, under: &UnderCopy, buffer: vk::Image) {
    let written = [vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::TRANSFER_WRITE)];
    let layout = |old, new, src, dst| {
        vk::ImageMemoryBarrier::default()
            .src_access_mask(src)
            .dst_access_mask(dst)
            .old_layout(old)
            .new_layout(new)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(under.image)
            .subresource_range(colour_range())
    };
    // What the image held is not needed: the copy writes all of what the blit reads.
    let into_copy = [layout(
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::AccessFlags::empty(),
        vk::AccessFlags::TRANSFER_WRITE,
    )];
    let into_blit = [layout(
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::AccessFlags::TRANSFER_WRITE,
        vk::AccessFlags::TRANSFER_READ,
    )];
    let copy = vk::BufferImageCopy::default()
        .buffer_offset(0)
        .buffer_row_length(under.size.width)
        .image_subresource(colour_layers())
        .image_offset(vk::Offset3D { x: 0, y: 0, z: 0 })
        .image_extent(vk::Extent3D {
            width: under.size.width,
            height: under.size.height,
            depth: 1,
        });
    // SAFETY: the command buffer is recording; the saved buffer holds `size` packed rows of the target's format and the
    // image, of that format, is at least `size`; both live until the submission finishes (each is retired, not
    // destroyed, while one may use it); `buffer` is in `TRANSFER_DST_OPTIMAL` from the frame's blit.
    unsafe {
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &written,
            &[],
            &into_copy,
        );
        device.cmd_copy_buffer_to_image(
            cmd,
            under.saved,
            under.image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[copy],
        );
        device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &into_blit,
        );
        device.cmd_blit_image(
            cmd,
            under.image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            buffer,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[under.blit],
            vk::Filter::NEAREST,
        );
    }
}

/// The blit that writes the part of `cursor` (a rectangle of a picture of `source` pixels, whose pixels are saved at the
/// origin of an image of their own) that falls in `region` of a buffer of `buffer` pixels, mapped as [`frame_blit`] maps
/// the whole picture. `None` when none of it does.
fn under_blit(
    cursor: Rect,
    region: Rect,
    from: Point,
    source: Size,
    buffer: Size,
    inverted: bool,
) -> Option<vk::ImageBlit> {
    let in_buffer = Rect::new(
        cursor.x.saturating_sub(from.x),
        cursor.y.saturating_sub(from.y),
        cursor.width,
        cursor.height,
    )
    .intersection(region)?;
    let mut blit = frame_blit(in_buffer, from, source, buffer, inverted)?;
    for corner in &mut blit.src_offsets {
        corner.x -= cursor.x;
        corner.y -= cursor.y;
    }
    Some(blit)
}

/// The blit that writes `region` of a buffer of `buffer` pixels from a picture of `source` pixels: buffer pixel `(x, y)`
/// is picture pixel `(from.x + x, from.y + y)`, and the buffer's rows are bottom first when `inverted`. `None` when no
/// pixel fits both.
fn frame_blit(region: Rect, from: Point, source: Size, buffer: Size, inverted: bool) -> Option<vk::ImageBlit> {
    let in_buffer = region
        .intersection(Rect::new(0, 0, buffer.width, buffer.height))
        .filter(|rect| !rect.is_empty())?;
    let in_picture = Rect::new(
        in_buffer.x.saturating_add(from.x),
        in_buffer.y.saturating_add(from.y),
        in_buffer.width,
        in_buffer.height,
    )
    .intersection(Rect::new(0, 0, source.width, source.height))
    .filter(|rect| !rect.is_empty())?;
    let (width, height) = (in_picture.width as i32, in_picture.height as i32);
    let x = in_picture.x - from.x;
    let y = in_picture.y - from.y;
    // A blit whose destination corners are swapped vertically writes the rows in reverse.
    let (top, bottom) = if inverted {
        let rows = buffer.height as i32;
        (rows - y, rows - y - height)
    } else {
        (y, y + height)
    };
    Some(vk::ImageBlit {
        src_subresource: colour_layers(),
        src_offsets: [
            vk::Offset3D {
                x: in_picture.x,
                y: in_picture.y,
                z: 0,
            },
            vk::Offset3D {
                x: in_picture.x + width,
                y: in_picture.y + height,
                z: 1,
            },
        ],
        dst_subresource: colour_layers(),
        dst_offsets: [
            vk::Offset3D { x, y: top, z: 0 },
            vk::Offset3D {
                x: x + width,
                y: bottom,
                z: 1,
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A blit's two corners as `(x, y)`.
    type Corners = [(i32, i32); 2];

    fn corners(blit: &vk::ImageBlit) -> (Corners, Corners) {
        let pair = |offsets: &[vk::Offset3D; 2]| [(offsets[0].x, offsets[0].y), (offsets[1].x, offsets[1].y)];
        (pair(&blit.src_offsets), pair(&blit.dst_offsets))
    }

    #[test]
    fn a_whole_frame_into_a_buffer_its_size_is_one_blit_of_every_pixel() {
        let size = Size::new(1280, 720);
        let blit = frame_blit(Rect::new(0, 0, 1280, 720), Point::ZERO, size, size, false).expect("a blit");
        assert_eq!(corners(&blit), ([(0, 0), (1280, 720)], [(0, 0), (1280, 720)]));
    }

    #[test]
    fn a_region_read_from_an_origin_is_cut_to_the_picture_and_the_buffer() {
        // Buffer pixel (x, y) is picture pixel (x + 100, y + 50); the picture ends at 300 x 200.
        let blit = frame_blit(
            Rect::new(0, 0, 400, 400),
            Point::new(100, 50),
            Size::new(300, 200),
            Size::new(250, 400),
            false,
        )
        .expect("a blit");
        assert_eq!(corners(&blit), ([(100, 50), (300, 200)], [(0, 0), (200, 150)]));
    }

    #[test]
    fn a_bottom_first_buffer_is_written_with_its_rows_reversed() {
        let size = Size::new(64, 32);
        let blit = frame_blit(Rect::new(0, 8, 64, 8), Point::ZERO, size, size, true).expect("a blit");
        assert_eq!(corners(&blit), ([(0, 8), (64, 16)], [(0, 24), (64, 16)]));
    }

    #[test]
    fn a_region_outside_the_picture_writes_nothing() {
        let size = Size::new(64, 64);
        assert!(frame_blit(Rect::new(0, 0, 64, 64), Point::new(64, 0), size, size, false).is_none());
        assert!(frame_blit(Rect::new(64, 0, 10, 10), Point::ZERO, size, size, false).is_none());
    }

    #[test]
    fn the_pixels_under_the_cursor_are_read_from_their_own_image_and_cut_like_the_frame() {
        // A 24 x 24 cursor at picture (90, 40); the buffer is the region read from picture (80, 30), 20 x 20 of it.
        let cursor = Rect::new(90, 40, 24, 24);
        let size = Size::new(200, 100);
        let blit = under_blit(
            cursor,
            Rect::new(0, 0, 20, 20),
            Point::new(80, 30),
            size,
            Size::new(20, 20),
            false,
        )
        .expect("a blit");
        // Buffer (10, 10) to (20, 20) is picture (90, 40) to (100, 50): the saved image's first 10 x 10.
        assert_eq!(corners(&blit), ([(0, 0), (10, 10)], [(10, 10), (20, 20)]));
        let flipped = under_blit(
            cursor,
            Rect::new(0, 0, 20, 20),
            Point::new(80, 30),
            size,
            Size::new(20, 20),
            true,
        )
        .expect("a blit");
        assert_eq!(corners(&flipped), ([(0, 0), (10, 10)], [(10, 10), (20, 0)]));
        assert!(
            under_blit(
                cursor,
                Rect::new(0, 0, 5, 5),
                Point::new(80, 30),
                size,
                Size::new(20, 20),
                false
            )
            .is_none(),
            "a cursor outside the region is not written"
        );
    }
}
