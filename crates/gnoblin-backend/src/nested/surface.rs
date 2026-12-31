//! One nested output's target: a renderer of the session's choice, a shared-memory pool and the
//! surface the pixels are committed to.
//!
//! The presentation rules are the ones the wire has, and each is a value here so it
//! can be tested without a socket:
//!
//! - **A slot is only written when the parent has released it.** [`Ring`] states
//!   which slots are free, and a frame with no free slot is not presented: the parent
//!   is still reading what it has, and writing over it would tear the pixels a person
//!   is looking at.
//! - **The parent is asked for a frame only when it has finished the last one.** The
//!   target knows whether a frame callback is outstanding, so a compositor that
//!   renders faster than its parent cannot queue frames. Nothing is drawn meanwhile, and
//!   the host keeps the output's damage until it is asked about it. A frame that was
//!   drawn and then found no free slot is not lost either: the renderer keeps it, the
//!   target collects its damage, and the next iteration sends it
//!   ([`NestedTarget::unpresented`]).
//! - **The frame is written whole and the damage is forwarded.** A slot is filled from
//!   the renderer in one pass and the frame's damage rectangles are stated to the
//!   parent as `damage_buffer`, so a parent that honours damage reads less than a whole
//!   frame. Writing the whole frame rather than only the damage is deliberate: a parent
//!   is free to ignore damage and draw the surface from the attached buffer, and half a
//!   frame in a buffer that was never fully filled is tearing for everyone who does.
//! - **The buffer matches the configure that asked for it.** Size and scale come from
//!   the parent, and [`plan`] decides the physical buffer size, the `wl_surface`
//!   buffer scale and whether a viewport destination is needed to state the logical
//!   size a fractional scale produces. A size the session chose over the parent's is
//!   [`exact_plan`]'s: the buffer is that many pixels, and the window takes the logical
//!   size they make at the parent's scale. The scale the session composes at is the
//!   output's own and may differ from the parent's: the buffer is the parent's pixels
//!   either way, and only the session's layout inside it changes.
//! - **A chosen refresh rate holds frames back.** An output whose refresh rate the
//!   session chose presents no faster than that rate ([`NestedTarget::due`]); the
//!   parent's frame callbacks still bound it from above.
//! - **A turned output turns in the parent.** The window stands upright on the parent's desktop the way a turned
//!   panel stands on its desk; the frame is composed upright in the turned space and attached with the
//!   `wl_surface.set_buffer_transform` that has the parent show it as that panel would
//!   ([`frame_buffer_transform`]), so the buffer is the frame with its axes exchanged under a quarter turn
//!   ([`turned_buffer`]) and the parent does the turning. Input on the window is turned back in `nested::input`.
//!
//! # Failure modes
//!
//! 1. **A frame is written into a buffer the parent still owns.** A taken slot is not
//!    free until its release arrives, and a frame with no free slot presents nothing:
//!    `ring_tests::a_slot_in_flight_is_not_taken_twice` and
//!    `ring_tests::a_full_ring_presents_nothing`.
//! 2. **A fractional scale produces a buffer the parent draws at the wrong size.** The
//!    buffer plan states the physical size and either the buffer scale or the viewport
//!    destination: `tests::an_integral_scale_needs_no_viewport`,
//!    `tests::a_fractional_scale_is_drawn_through_the_viewport` and
//!    `tests::a_parent_without_a_viewport_falls_back_to_a_whole_scale`.
//!    A size the session chose is shown one buffer pixel per parent pixel, and a parent
//!    with no viewport that cannot do that refuses it:
//!    `tests::a_chosen_size_is_drawn_at_its_own_pixels`.
//! 3. **A parent that cannot scale gets buffers at the wrong size.** A `wl_surface`
//!    older than version 3 has no buffer scale, so the plan draws at one physical
//!    pixel per logical pixel: `tests::a_surface_without_a_buffer_scale_draws_at_one_to_one`.
//! 4. **A resize leaves the renderer and the pool disagreeing.** A configure creates
//!    the new pool before it touches the renderer, and a renderer that cannot resize
//!    destroys the pool it was going to use, so the target is never half resized.
//! 5. **A release from a replaced pool frees a slot of the new one.** Every pool has a
//!    generation and a release carries it, so `NestedTarget::release` ignores a
//!    generation that is not the current one.
//! 6. **A supersampled output writes its hi-res frame into the parent's buffer.** The
//!    renderer composes at `mode * s`; the shared-memory buffer stays at the mode the
//!    parent's window has, and [`Image::downsample`] averages the one into the other
//!    before the slot is written. A factor the buffer cannot honour (the parent has no
//!    viewport and rounded a fractional scale, so the buffer is not the mode) is refused
//!    by [`NestedTarget::check_supersample`] before the renderer is touched.
//! 7. **A turned frame reaches the parent sideways or at the wrong size.** The buffer is planned from the window
//!    (upright on the parent) and its axes exchanged, the viewport states the window's logical size, and the transform
//!    is stated whenever it changes: `tests::a_turned_output_plans_the_window_upright_and_the_buffer_turned`. A parent
//!    surface too old to state a transform (version 1) is refused a turn ([`NestedTarget::can_turn`]).
//! 8. **The GPU device is lost and the output never draws again.** A target whose draw returns [`RenderError::Lost`]
//!    is lost; the backend's `render` rebuilds its renderer on a new device ([`NestedTarget::rebuild`], paced by
//!    [`crate::render::recovery::RebuildPacing`]), its dmabuf buffers are made again on the next frame, and the host
//!    is asked for the whole output. The rule is tested in `crate::render::recovery` and through the headless backend
//!    (`a_lost_renderer_is_rebuilt_and_the_whole_output_drawn_again`), which share it; a nested session against a
//!    real parent has no way to lose its device on demand.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use gnoblin_output::DisplayMode;
use gnoblin_output::supersample::virtual_size;
use gnoblin_render_frame::geometry::frame_buffer_transform;
use gnoblin_types::{Orientation, Rect, Scale, Size};
use smithay::backend::allocator::Buffer as _;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::utils::Transform;
use wayland_client::protocol::wl_buffer;
use wayland_client::protocol::{wl_output, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1};
use wayland_protocols::wp::presentation_time::client::wp_presentation::WpPresentation;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use super::NestedError;
use super::feedback::{Flights, PRESENTATION_DEPTH};
use super::handler::{FeedbackKey, Handler, OutputKey, SlotKey};
use super::host_dmabuf::HostDmabuf;
use super::present_dmabuf::{DmabufPresenter, GpuSlots, presentable};
use crate::Present;
use crate::gpu::{GpuTarget, TargetParts};
use crate::render::recovery::Recovery;
use crate::render::renderer::{AnyRenderer, GpuShare, RendererKind};
use crate::{Output, Target};
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::OutputFrame;
use gnoblin_render_frame::frame::SecureTreatment;
use gnoblin_render_frame::image::Image;

use crate::log;

/// How many buffers one nested output cycles through.
///
/// Two is the smallest number that lets the parent still be reading one while the
/// session draws the next; a third would only matter for a parent that holds buffers
/// far longer than a frame.
const SLOTS: usize = 2;

/// The alignment of one slot inside the pool.
///
/// `wl_shm` does not require it, but every compositor that maps a pool does so in
/// whole pages, and an aligned slot keeps a buffer's first row on its own page.
const SLOT_ALIGNMENT: usize = 4096;

/// The largest buffer this backend will create, in pixels on one axis.
///
/// A parent can state any configure size, and creating a pool for a nonsense one would
/// be a multi-gigabyte allocation before anything is drawn. It is deliberately far
/// above any monitor and well below anything that would exhaust a session's memory.
pub(super) const MAX_EXTENT: u32 = 16384;

/// A counter for the pool files this process creates, so two sessions in one process
/// never pick the same name.
static POOL_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Which pool slots are free.
///
/// A slot is taken while a frame in it is on the wire and released when the parent says
/// it is done with it.
#[derive(Debug)]
pub(crate) struct Ring {
    /// Whether each slot is free to draw into, indexed by slot.
    free: Vec<bool>,
}

impl Ring {
    /// A ring of `slots` free slots.
    pub fn new(slots: usize) -> Self {
        Self {
            free: vec![true; slots],
        }
    }

    /// Takes a free slot.
    pub fn take(&mut self) -> Option<usize> {
        let index = self.free.iter().position(|free| *free)?;
        if let Some(entry) = self.free.get_mut(index) {
            *entry = false;
        }
        Some(index)
    }

    /// Returns a slot the parent has finished with.
    ///
    /// A slot outside the ring is ignored: a release from a pool that a resize replaced
    /// names slots the current ring never had.
    pub fn release(&mut self, slot: u8) {
        if let Some(entry) = self.free.get_mut(usize::from(slot)) {
            *entry = true;
        }
    }

    /// How many slots are free.
    #[cfg(test)]
    pub fn available(&self) -> usize {
        self.free.iter().filter(|free| **free).count()
    }

    /// Whether no slot is free.
    #[cfg(test)]
    pub fn is_full(&self) -> bool {
        self.available() == 0
    }
}

/// What a logical size and a compositing scale become on the wire.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct BufferPlan {
    /// The buffer's size in physical pixels.
    pub physical: Size,
    /// The `wl_surface.set_buffer_scale` value, or [`None`] for a surface too old to
    /// have one.
    pub buffer_scale: Option<i32>,
    /// The viewport destination, which states the logical size a fractional scale
    /// produces, or [`None`] when the buffer scale already says it.
    pub destination: Option<Size>,
}

/// How a logical size and a compositing scale become a buffer.
///
/// `viewport` is whether the parent has a `wp_viewporter`, and `buffer_scale` whether
/// its `wl_surface` is new enough to state one.
pub(crate) fn plan(size: Size, scale: Scale, viewport: bool, buffer_scale: bool) -> BufferPlan {
    if !buffer_scale {
        // Without `set_buffer_scale` a surface's logical size *is* its buffer's, so the
        // only buffer it can accept is one at one physical pixel per logical one.
        return BufferPlan {
            physical: size,
            buffer_scale: None,
            destination: None,
        };
    }
    if scale.denominator() == 1 {
        let steps = scale.numerator();
        return BufferPlan {
            physical: Size::new(size.width.saturating_mul(steps), size.height.saturating_mul(steps)),
            buffer_scale: Some(i32::try_from(steps).unwrap_or(i32::MAX)),
            destination: None,
        };
    }
    if viewport {
        // A fractional scale is drawn by handing the parent a buffer of the physical
        // size and telling it, through the viewport, which logical size it stands for.
        return BufferPlan {
            physical: physical_size(size, scale),
            buffer_scale: Some(1),
            destination: Some(size),
        };
    }
    // No viewport: a fractional scale cannot be stated, so the nearest whole one is
    // used. It is drawn slightly wrong for a person looking closely, and it is still a
    // correct buffer the parent accepts.
    let steps = rounded_scale(scale);
    BufferPlan {
        physical: Size::new(size.width.saturating_mul(steps), size.height.saturating_mul(steps)),
        buffer_scale: Some(i32::try_from(steps).unwrap_or(i32::MAX)),
        destination: None,
    }
}

/// The size of the buffer that holds the frame of an output turned by `orientation` whose window is shown as `plan`
/// says. The window stands upright on the parent's desktop and the frame is composed upright in the turned space, so a
/// quarter turn exchanges the axes of the window's physical size. The parent turns the buffer back with
/// [`frame_buffer_transform`].
pub(crate) fn turned_buffer(plan: &BufferPlan, orientation: Orientation) -> Size {
    if orientation.swaps_axes() {
        plan.physical.swapped()
    } else {
        plan.physical
    }
}

/// The wire's value of a Smithay transform.
fn wire_transform(transform: Transform) -> wl_output::Transform {
    match transform {
        Transform::Normal => wl_output::Transform::Normal,
        Transform::_90 => wl_output::Transform::_90,
        Transform::_180 => wl_output::Transform::_180,
        Transform::_270 => wl_output::Transform::_270,
        Transform::Flipped => wl_output::Transform::Flipped,
        Transform::Flipped90 => wl_output::Transform::Flipped90,
        Transform::Flipped180 => wl_output::Transform::Flipped180,
        Transform::Flipped270 => wl_output::Transform::Flipped270,
    }
}

impl BufferPlan {
    /// The logical size the parent shows the buffer at: the viewport's destination, or the buffer over its scale.
    pub(crate) fn logical(&self) -> Size {
        if let Some(destination) = self.destination {
            return destination;
        }
        let steps = self
            .buffer_scale
            .and_then(|steps| u32::try_from(steps).ok())
            .unwrap_or(1)
            .max(1);
        Size::new(self.physical.width / steps, self.physical.height / steps)
    }
}

/// How a buffer of exactly `pixels` is shown on a parent surface at the parent's `scale`: what a size the session chose
/// over the parent's configure becomes on the wire. The window takes [`BufferPlan::logical`], the size those pixels
/// make at the parent's scale.
///
/// [`None`] when the parent cannot show the pixels one to one: it has no viewport, and they are not a whole number of
/// its whole buffer scale.
pub(crate) fn exact_plan(pixels: Size, scale: Scale, viewport: bool, buffer_scale: bool) -> Option<BufferPlan> {
    if !buffer_scale {
        // A surface with no buffer scale shows one buffer pixel per logical pixel, whatever its output's scale.
        return Some(BufferPlan {
            physical: pixels,
            buffer_scale: None,
            destination: None,
        });
    }
    let steps = rounded_scale(scale);
    let whole = scale.denominator() == 1 || !viewport;
    if whole && pixels.width.is_multiple_of(steps) && pixels.height.is_multiple_of(steps) {
        return Some(BufferPlan {
            physical: pixels,
            buffer_scale: Some(i32::try_from(steps).unwrap_or(i32::MAX)),
            destination: None,
        });
    }
    viewport.then(|| {
        let logical = scale.logical_size(pixels);
        BufferPlan {
            physical: pixels,
            buffer_scale: Some(1),
            destination: Some(Size::new(logical.width.max(1), logical.height.max(1))),
        }
    })
}

/// The physical extent of a logical one at a scale, rounded half up.
fn physical_size(size: Size, scale: Scale) -> Size {
    Size::new(physical_extent(size.width, scale), physical_extent(size.height, scale))
}

/// One axis of [`physical_size`].
pub(crate) fn physical_extent(logical: u32, scale: Scale) -> u32 {
    let numerator = u64::from(logical) * u64::from(scale.numerator());
    let divisor = u64::from(scale.denominator());
    let rounded = (numerator + divisor / 2) / divisor;
    u32::try_from(rounded).unwrap_or(u32::MAX).max(1)
}

/// A fractional scale as the nearest whole number of physical pixels per logical one.
fn rounded_scale(scale: Scale) -> u32 {
    let numerator = u64::from(scale.numerator());
    let divisor = u64::from(scale.denominator());
    let rounded = (numerator + divisor / 2) / divisor;
    u32::try_from(rounded).unwrap_or(1).max(1)
}

/// A shared-memory pool and the buffers a target cycles through.
struct Pool {
    /// The file the buffers live in, kept for writing pixels into.
    file: File,
    /// The pool object, kept so it can be destroyed when a resize replaces it.
    pool: wl_shm_pool::WlShmPool,
    /// The buffer objects, one per slot, in slot order.
    buffers: Vec<wl_buffer::WlBuffer>,
    /// Which pool this is, so a release for an older one is identifiable.
    generation: u32,
    /// Bytes from one row of pixels to the next.
    stride: usize,
    /// The width of each buffer, in physical pixels.
    width: u32,
    /// The height of each buffer, in physical pixels.
    height: u32,
    /// Bytes from one slot's start to the next, padded to the pool's slot alignment.
    slot_bytes: usize,
}

impl Pool {
    /// A pool of [`SLOTS`] buffers of `physical` pixels.
    fn new(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<Handler>,
        index: usize,
        generation: u32,
        physical: Size,
        format: wl_shm::Format,
    ) -> Result<Self, NestedError> {
        let width = i32::try_from(physical.width).map_err(|_| NestedError::NoFormat)?;
        let height = i32::try_from(physical.height).map_err(|_| NestedError::NoFormat)?;
        let stride = usize::try_from(width)
            .ok()
            .and_then(|width| width.checked_mul(4))
            .ok_or(NestedError::NoFormat)?;
        let rows = usize::try_from(height).map_err(|_| NestedError::NoFormat)?;
        let slot_bytes = align_up(stride.checked_mul(rows).ok_or(NestedError::NoFormat)?);
        let length = slot_bytes.checked_mul(SLOTS).ok_or(NestedError::NoFormat)?;
        let length = i32::try_from(length).map_err(|_| NestedError::NoFormat)?;
        let file = anonymous_file(usize::try_from(length).unwrap_or(0)).map_err(NestedError::Buffer)?;
        let pool = shm.create_pool(file.as_fd(), length, qh, ());
        let mut buffers = Vec::with_capacity(SLOTS);
        for slot in 0..SLOTS {
            buffers.push(pool.create_buffer(
                i32::try_from(slot * slot_bytes).map_err(|_| NestedError::NoFormat)?,
                width,
                height,
                i32::try_from(stride).map_err(|_| NestedError::NoFormat)?,
                format,
                qh,
                SlotKey {
                    index,
                    generation,
                    slot: u8::try_from(slot).unwrap_or(0),
                },
            ));
        }
        Ok(Self {
            file,
            pool,
            buffers,
            generation,
            stride,
            width: physical.width,
            height: physical.height,
            slot_bytes,
        })
    }

    /// Where a slot starts in the file.
    fn offset(&self, slot: usize) -> usize {
        slot * self.slot_bytes
    }

    /// Tells the parent this pool is no longer needed.
    ///
    /// The buffers created from it stay valid until the parent releases them, which is
    /// what `wl_shm_pool.destroy` states, so a frame in flight is not torn down.
    fn destroy(self) {
        self.pool.destroy();
    }
}

/// Whether the parent's last frame is still on the wire.
///
/// | State      | Event                 | Result                                    |
/// |------------|-----------------------|-------------------------------------------|
/// | `Idle`     | present a frame       | sent, becomes `Awaiting`                  |
/// | `Awaiting` | present a frame       | refused (`AlreadyAwaiting`), nothing sent |
/// | `Awaiting` | parent frame callback | becomes `Idle`                            |
/// | `Idle`     | parent frame callback | stays `Idle` (a stray callback)           |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameWait {
    /// No frame is waiting for the parent, so the next present may send one.
    Idle,
    /// A frame is on the wire and the parent has not called back yet.
    Awaiting,
}

/// The buffer scale the parent was last told. A fresh or resized target has told it
/// nothing, so the first present states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BufferScaleState {
    /// Nothing has been stated to the parent since the surface was made or resized.
    Unstated,
    /// The parent was told this buffer scale.
    Stated(i32),
}

/// Which kind of buffer a frame was put in.
enum Taken {
    /// A slot of the shared-memory pool.
    Shm,
    /// A slot of the GPU buffers.
    Gpu,
}

/// One nested output: the renderer, the pool and the surface.
pub struct NestedTarget {
    /// The output this target presents. Its mode is physical, so its logical size is
    /// the size the parent configured.
    output: Output,
    /// The renderer that draws the output's pixels: software, GLES or Vulkan, offscreen. The frame is read back and
    /// written into the shared-memory slot, so the host receives the pixels the same renderer draws on any backend.
    renderer: AnyRenderer,
    /// The frame last drawn, kept only when it has a secure layer, so a capture can mask it.
    display: Option<OutputFrame>,
    /// The parent's surface the output is presented on.
    surface: wl_surface::WlSurface,
    /// The viewport that scales the buffer to the surface's logical size, if the parent has one.
    viewport: Option<WpViewport>,
    /// The parent's shared-memory global, used to create pools.
    shm: wl_shm::WlShm,
    /// The queue handle, used to create pools and buffers.
    qh: QueueHandle<Handler>,
    /// The record index, which is what the frame callback and the buffers carry.
    index: usize,
    /// The shared-memory pool the slots live in.
    pool: Pool,
    /// Which slots are free to draw into.
    ring: Ring,
    /// Whether a frame is on the wire and its callback has not arrived.
    frame: FrameWait,
    /// The damage that has not reached the parent yet, in the output's logical space.
    damage: Vec<Rect>,
    /// Whether the renderer holds a frame the parent has not been sent because every slot was still in the parent's
    /// hands. The host reports a change once, so without this the picture would wait for the next one.
    unpresented: bool,
    /// How many frames the target has presented.
    presents: u64,
    /// The shared-memory pixel format of the buffers.
    format: wl_shm::Format,
    /// The buffer scale last stated to the parent, so a steady frame repeats nothing.
    buffer_scale: BufferScaleState,
    /// The turn the parent was last told the buffers carry (`wl_surface.set_buffer_transform`); a new surface carries
    /// none, so an upright output never states one.
    stated_turn: Orientation,
    /// How the buffers are shown on the parent's surface: the window's physical size, the buffer scale and the viewport
    /// destination. A turned output's buffers are [`turned_buffer`] of it.
    plan: BufferPlan,
    /// The shortest time between two presents, when the session chose the output's refresh rate; [`None`] paces the
    /// output by the parent's frame callbacks alone.
    interval: Option<Duration>,
    /// When the last frame was committed to the parent.
    presented_at: Option<Instant>,
    /// One row of packed slot pixels, so a frame with damage allocates nothing.
    scratch: Vec<u8>,
    /// Presentation through the parent's dmabuf import, where the parent offers one.
    gpu: GpuPath,
    /// Whether the renderer's device was lost, and when it is rebuilt.
    pub(crate) recovery: Recovery,
    /// The frames presented with feedback that the host is not told of yet.
    flights: Flights,
}

impl NestedTarget {
    /// The parent answered the frame `serial`: shown at `answer`, or discarded.
    pub(crate) fn feedback_answered(&mut self, serial: u64, answer: Option<crate::Presentation>) {
        self.flights.answer(serial, answer);
    }

    /// The oldest frame the parent has answered and the host is not told of yet: its presentation, or [`None`] inside
    /// for a frame the parent discarded. [`None`] when the oldest frame is still waiting for its answer.
    pub(crate) fn next_presentation(&mut self) -> Option<Option<crate::Presentation>> {
        self.flights.take_ready()
    }
}

/// A shared handle on what allocates the buffers frames are presented in, so every output of a session uses one device.
pub(crate) type SharedPresenter = std::sync::Arc<std::sync::Mutex<Box<dyn DmabufPresenter>>>;

/// The generations of the GPU buffers carry this bit, so a release is never mistaken for one of the pool's.
const GPU_GENERATION: u32 = 1 << 31;

/// The buffers of one size a target presents through the parent's dmabuf import.
struct GpuRing {
    /// Which of them the parent has.
    slots: GpuSlots,
    /// Each buffer's memory, kept alive for as long as the parent may read it, and its `wl_buffer` once the parent has
    /// created it.
    buffers: Vec<(Dmabuf, Option<wl_buffer::WlBuffer>)>,
}

impl GpuRing {
    /// Tells the parent the buffers are no longer needed.
    fn destroy(self) {
        for (_, buffer) in self.buffers {
            if let Some(buffer) = buffer {
                buffer.destroy();
            }
        }
    }
}

/// Whether and how a target presents through the parent's dmabuf import.
enum DmabufPath {
    /// No buffers made yet: the first frame that can use the path makes them.
    Unbuilt,
    /// The buffers exist, or are being created by the parent.
    Ring(GpuRing),
    /// The path is over for this output: the parent refused a buffer, the device allocates none, or a frame could not be
    /// drawn into one. Every frame goes through shared memory.
    Retired,
}

/// The pieces of the GPU path a target holds.
struct GpuPath {
    state: DmabufPath,
    /// The parent's dmabuf global and what it said it imports, when the parent offers one and the session asked for the
    /// path.
    host: Option<(zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, HostDmabuf)>,
    /// What allocates and fills the buffers.
    presenter: Option<SharedPresenter>,
    /// The next generation of buffers.
    next_generation: u32,
    /// How many frames went to the parent through the GPU path.
    presents: u64,
}

impl std::fmt::Debug for NestedTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NestedTarget")
            .field("output", &self.output)
            .field("physical", &Size::new(self.pool.width, self.pool.height))
            .field("frame", &self.frame)
            .field("presents", &self.presents)
            .finish_non_exhaustive()
    }
}

impl NestedTarget {
    /// A target that presents `output` on `surface`, with buffers shown on it as `plan` says.
    ///
    /// # Errors
    ///
    /// [`NestedError::NoFormat`] for a size this backend will not allocate,
    /// [`NestedError::Buffer`] when the pool's file cannot be created, and
    /// [`NestedError::Render`] when the renderer `kind` names cannot be created on this machine.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        qh: &QueueHandle<Handler>,
        shm: &wl_shm::WlShm,
        format: wl_shm::Format,
        surface: wl_surface::WlSurface,
        viewport: Option<WpViewport>,
        index: usize,
        output: Output,
        plan: BufferPlan,
        kind: RendererKind,
        share: &mut GpuShare,
        gpu: Option<(zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, HostDmabuf, SharedPresenter)>,
    ) -> Result<Self, NestedError> {
        if plan.physical.width > MAX_EXTENT || plan.physical.height > MAX_EXTENT {
            return Err(NestedError::NoFormat);
        }
        let buffer = turned_buffer(&plan, output.orientation);
        let composed = composed_size(buffer, output.supersample);
        if composed.width > MAX_EXTENT || composed.height > MAX_EXTENT {
            return Err(NestedError::NoFormat);
        }
        let renderer = AnyRenderer::new_sharing(kind, composed, share).map_err(NestedError::Render)?;
        let pool = Pool::new(shm, qh, index, 1, buffer, format)?;
        let mut target = Self {
            output,
            renderer,
            display: None,
            surface,
            viewport,
            shm: shm.clone(),
            qh: qh.clone(),
            index,
            pool,
            ring: Ring::new(SLOTS),
            frame: FrameWait::Idle,
            damage: Vec::new(),
            unpresented: false,
            presents: 0,
            recovery: Recovery::default(),
            flights: Flights::default(),
            format,
            buffer_scale: plan
                .buffer_scale
                .map_or(BufferScaleState::Unstated, BufferScaleState::Stated),
            stated_turn: Orientation::Normal,
            plan,
            interval: None,
            presented_at: None,
            scratch: Vec::new(),
            gpu: match gpu {
                Some((global, host, presenter)) => GpuPath {
                    state: DmabufPath::Unbuilt,
                    host: Some((global, host)),
                    presenter: Some(presenter),
                    next_generation: 1,
                    presents: 0,
                },
                None => GpuPath {
                    state: DmabufPath::Retired,
                    host: None,
                    presenter: None,
                    next_generation: 1,
                    presents: 0,
                },
            },
        };
        target.damage_whole();
        Ok(target)
    }

    /// The output this target presents.
    #[must_use]
    pub fn output(&self) -> &Output {
        &self.output
    }

    /// The logical size the parent shows this target's window at: the size its input positions are stated in.
    #[must_use]
    pub(crate) fn window(&self) -> Size {
        self.plan.logical()
    }

    /// Whether a frame is on the wire and the parent has not finished it.
    #[must_use]
    pub fn awaiting_frame(&self) -> bool {
        self.frame == FrameWait::Awaiting
    }

    /// Whether the renderer holds a frame the parent has not been sent yet, because every slot was still in its hands
    /// when the frame was drawn. The next iteration sends it, with the damage it collected.
    #[must_use]
    pub fn unpresented(&self) -> bool {
        self.unpresented
    }

    /// How many frames this target presented.
    #[must_use]
    pub fn presents(&self) -> u64 {
        self.presents
    }

    /// The damage the next present will forward, in the output's logical space.
    #[must_use]
    pub fn damage(&self) -> &[Rect] {
        &self.damage
    }

    /// The pixels of the last frame drawn, read back from the renderer, with each secure
    /// layer drawn as `treatment` says.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when pixman cannot copy the buffer out.
    pub fn capture(&mut self, with_cursor: bool, treatment: SecureTreatment) -> Result<Image, RenderError> {
        self.read_back(with_cursor, treatment)
    }

    /// The bytes this target's renderer holds, by what holds them.
    #[must_use]
    pub fn footprint(&self) -> gnoblin_render_frame::footprint::Footprint {
        self.renderer.footprint()
    }

    /// What this target's renderer draws with, as its driver names it.
    #[must_use]
    pub fn identity(&self) -> &gnoblin_render_frame::identity::RendererIdentity {
        self.renderer.identity()
    }

    /// Applies a new configure: the mode the output is in, the scale it composes at, and how its buffers are shown on
    /// the parent's surface.
    ///
    /// The buffer is replaced, so the whole output is damaged: the pixels the parent
    /// holds are the old size and cannot be reused.
    ///
    /// # Errors
    ///
    /// [`NestedError::NoFormat`] for a mode with no pixels or a size this backend will
    /// not allocate, [`NestedError::Buffer`] when the new pool cannot be created, and
    /// [`NestedError::Render`] when the renderer cannot resize. The old pool and buffer
    /// are kept on failure, so a parent that states an impossible size does not leave
    /// the output blank.
    pub(crate) fn resize(&mut self, output: Output, plan: BufferPlan) -> Result<(), NestedError> {
        if output.mode.width == 0 || output.mode.height == 0 {
            return Err(NestedError::NoFormat);
        }
        if plan.physical.width > MAX_EXTENT || plan.physical.height > MAX_EXTENT {
            return Err(NestedError::NoFormat);
        }
        let buffer = turned_buffer(&plan, output.orientation);
        let composed = composed_size(buffer, output.supersample);
        if composed.width > MAX_EXTENT || composed.height > MAX_EXTENT {
            return Err(NestedError::NoFormat);
        }
        // A configure that moves the buffer off the mode (the parent lost its viewport) cannot keep a factor.
        if !output.supersample.is_identity() {
            Self::check_composition(&output, plan.physical, output.supersample)?;
        }
        if plan == self.plan
            && output.supersample == self.output.supersample
            && output.orientation == self.output.orientation
        {
            // The buffers stay as they are: only the refresh rate, or the scale the session composes at inside them,
            // changed. A new scale moves every logical pixel, so the whole output is drawn again.
            let rescaled = output.scale != self.output.scale;
            self.output = output;
            if rescaled {
                self.damage_whole();
            }
            return Ok(());
        }
        // The pool is created first and the renderer resized second: whichever step
        // fails, the target is left exactly as it was.
        let pool = Pool::new(
            &self.shm,
            &self.qh,
            self.index,
            self.pool.generation.wrapping_add(1),
            buffer,
            self.format,
        )?;
        if let Err(error) = self.renderer.resize(composed) {
            pool.destroy();
            return Err(NestedError::Render(error));
        }
        let previous = std::mem::replace(&mut self.pool, pool);
        previous.destroy();
        self.output = output;
        self.plan = plan;
        self.ring = Ring::new(SLOTS);
        // The GPU buffers are the old size; the next frame makes new ones. A path that was retired stays retired.
        if let DmabufPath::Ring(ring) = std::mem::replace(&mut self.gpu.state, DmabufPath::Unbuilt) {
            ring.destroy();
        }
        // The buffer scale is a property of the surface rather than of a buffer, and it
        // may have changed with the configure, so the next present states it again.
        self.buffer_scale = BufferScaleState::Unstated;
        self.damage_whole();
        Ok(())
    }

    /// Whether the output can be composed at `supersample` times its mode, changing nothing.
    ///
    /// The shared-memory buffer is `buffer` pixels and the display shows the mode, so the factor needs the two to be
    /// the same size (a parent that cannot state a viewport and rounded a fractional scale has a buffer that is not
    /// the mode), the virtual size to be whole, and the virtual size to be within what this backend allocates.
    ///
    /// # Errors
    ///
    /// [`NestedError::Supersample`] naming which of the three failed.
    pub(crate) fn check_supersample(&self, supersample: Scale) -> Result<(), NestedError> {
        Self::check_composition(&self.output, self.plan.physical, supersample)
    }

    /// Whether the output can be turned by `orientation`: upright always, and turned when the parent's surface can be
    /// told a buffer transform (`wl_surface` version 2 and later).
    #[must_use]
    pub(crate) fn can_turn(&self, orientation: Orientation) -> bool {
        orientation == Orientation::Normal || self.surface.version() >= 2
    }

    /// The rule of [`Self::check_supersample`] for an output and the buffer a parent's configure planned for it.
    pub(crate) fn check_composition(output: &Output, buffer: Size, supersample: Scale) -> Result<(), NestedError> {
        if supersample.is_identity() {
            return Ok(());
        }
        if buffer != Size::new(output.mode.width, output.mode.height) {
            return Err(NestedError::Supersample(format!(
                "the parent's {}x{} buffer is not the {}x{} mode, so the output cannot be composed at a multiple of it",
                buffer.width, buffer.height, output.mode.width, output.mode.height
            )));
        }
        virtual_size(output.mode, supersample, MAX_EXTENT)
            .map(|_| ())
            .map_err(|error| NestedError::Supersample(error.to_string()))
    }

    /// Composes the output at `supersample` times its mode from now on, damaging the whole output.
    ///
    /// # Errors
    ///
    /// As [`Self::check_supersample`], and [`NestedError::Render`] when the renderer cannot make the larger surface.
    /// The renderer keeps the one it had on failure.
    pub(crate) fn set_supersample(&mut self, supersample: Scale) -> Result<(), NestedError> {
        if supersample == self.output.supersample {
            return Ok(());
        }
        self.check_supersample(supersample)?;
        let composed = composed_size(Size::new(self.pool.width, self.pool.height), supersample);
        self.renderer.resize(composed).map_err(NestedError::Render)?;
        self.output.supersample = supersample;
        self.damage_whole();
        Ok(())
    }

    /// Puts a renderer of the same kind and size on the GPU `share` holds in place of one whose device was lost (a new
    /// device, since a lost one is dropped from the share). The dmabuf buffers, made for the old device's frames, are
    /// given back and made again on the next frame; the new target holds no pixels, so the whole output is damaged.
    ///
    /// # Errors
    ///
    /// The new renderer's [`RenderError`]; the lost renderer is kept.
    pub(crate) fn rebuild(&mut self, share: &mut GpuShare) -> Result<(), RenderError> {
        let composed = composed_size(Size::new(self.pool.width, self.pool.height), self.output.supersample);
        self.renderer = AnyRenderer::new_sharing(self.renderer.kind(), composed, share)?;
        self.display = None;
        if let DmabufPath::Ring(ring) = std::mem::replace(&mut self.gpu.state, DmabufPath::Unbuilt) {
            ring.destroy();
        }
        self.damage_whole();
        Ok(())
    }

    /// Presents no faster than one frame each `interval`, or only as the parent's frame callbacks allow with [`None`].
    pub(crate) fn set_interval(&mut self, interval: Option<Duration>) {
        self.interval = interval;
    }

    /// When the next frame may be presented, while that is after `now`: the output's chosen refresh rate holds it back.
    /// [`None`] when a frame may be presented now.
    pub(crate) fn due(&self, now: Instant) -> Option<Instant> {
        let next = self.presented_at?.checked_add(self.interval?)?;
        (next > now).then_some(next)
    }

    /// The parent released one of this target's buffers.
    pub(crate) fn release(&mut self, generation: u32, slot: u8) {
        if generation == self.pool.generation {
            self.ring.release(slot);
        } else if let DmabufPath::Ring(ring) = &mut self.gpu.state {
            ring.slots.release(generation, slot);
        }
    }

    /// What the parent said about its dmabuf import changed: the next buffers are made against the new list.
    pub(crate) fn set_host_dmabuf(&mut self, offer: HostDmabuf) {
        if let Some((_, known)) = self.gpu.host.as_mut() {
            *known = offer;
        }
    }

    /// Installs the presenter every output of the session shares, after the target exists.
    pub(crate) fn set_presenter(&mut self, presenter: SharedPresenter) {
        self.gpu.presenter = Some(presenter);
        // A presenter that was refused before is given a second chance: it is a different one.
        if matches!(self.gpu.state, DmabufPath::Retired) && self.gpu.host.is_some() {
            self.gpu.state = DmabufPath::Unbuilt;
        }
    }

    /// How many frames reached the parent as GPU buffers, as opposed to shared memory.
    #[must_use]
    pub fn gpu_presents(&self) -> u64 {
        self.gpu.presents
    }

    /// Whether the GPU path was given up for this output.
    #[must_use]
    pub fn gpu_retired(&self) -> bool {
        matches!(self.gpu.state, DmabufPath::Retired)
    }

    /// The parent created a GPU buffer.
    pub(crate) fn gpu_buffer_created(&mut self, generation: u32, slot: u8, buffer: wl_buffer::WlBuffer) {
        if let DmabufPath::Ring(ring) = &mut self.gpu.state
            && ring.slots.generation == generation
            && let Some(entry) = ring.buffers.get_mut(usize::from(slot))
        {
            entry.1 = Some(buffer);
            ring.slots.created(slot);
            return;
        }
        // A buffer of a generation that was replaced.
        buffer.destroy();
    }

    /// The parent refused a GPU buffer: the path is over for this output.
    pub(crate) fn gpu_buffer_failed(&mut self, generation: u32) {
        let current = matches!(&self.gpu.state, DmabufPath::Ring(ring) if ring.slots.generation == generation);
        if current {
            if let DmabufPath::Ring(ring) = &mut self.gpu.state {
                ring.slots.failed();
            }
            log::warn!(
                area = "nested",
                "the parent refused a GPU buffer, so this output presents through shared memory from now on"
            );
            self.retire_gpu();
        }
    }

    /// Gives the GPU path up for this output, destroying what it made.
    fn retire_gpu(&mut self) {
        if let DmabufPath::Ring(ring) = std::mem::replace(&mut self.gpu.state, DmabufPath::Retired) {
            ring.destroy();
        }
    }

    /// Whether this frame may go through the GPU path: the parent offers it, a presenter is installed, the renderer can
    /// take part, and the frame is the size of the buffer (a supersampled frame is averaged down on the CPU).
    fn gpu_usable(&mut self) -> bool {
        if matches!(self.gpu.state, DmabufPath::Retired) || !self.output.supersample.is_identity() {
            return false;
        }
        let (Some((_, host)), Some(presenter)) = (self.gpu.host.as_ref(), self.gpu.presenter.as_ref()) else {
            return false;
        };
        if !host.offers_formats() {
            return false;
        }
        let Ok(presenter) = presenter.lock() else {
            return false;
        };
        presenter.can_fill(&mut self.renderer)
    }

    /// Allocates the GPU buffers and asks the parent to create them, once.
    fn build_gpu_ring(&mut self) {
        let (Some((global, host)), Some(presenter)) = (self.gpu.host.clone(), self.gpu.presenter.clone()) else {
            return;
        };
        let size = Size::new(self.pool.width, self.pool.height);
        // The pairs the renderer copies its frame into: for Vulkan those it writes on the GPU first, not every pair it
        // samples (a tiled pair it only samples would leave it nothing but a refusal).
        let drawable = self.renderer.frame_copy_formats();
        let formats = presentable(&host.formats(), drawable.as_deref());
        if formats.is_empty() {
            log::debug!(
                area = "nested",
                "the parent and the renderer share no format, so frames go through shared memory"
            );
            self.gpu.state = DmabufPath::Retired;
            return;
        }
        let generation = GPU_GENERATION | self.gpu.next_generation;
        self.gpu.next_generation = (self.gpu.next_generation + 1) & !GPU_GENERATION;
        let mut buffers = Vec::with_capacity(SLOTS);
        {
            let Ok(mut presenter) = presenter.lock() else {
                self.gpu.state = DmabufPath::Retired;
                return;
            };
            for _ in 0..SLOTS {
                match presenter.allocate(host.device(), size, &formats) {
                    Ok(buffer) => buffers.push((buffer, None)),
                    Err(error) => {
                        log::debug!(area = "nested", %error, "no GPU buffer, so frames go through shared memory");
                        self.gpu.state = DmabufPath::Retired;
                        return;
                    }
                }
            }
        }
        for (slot, (buffer, _)) in buffers.iter().enumerate() {
            let params = global.create_params(
                &self.qh,
                SlotKey {
                    index: self.index,
                    generation,
                    slot: u8::try_from(slot).unwrap_or(0),
                },
            );
            let format = buffer.format();
            let modifier = u64::from(format.modifier);
            for (plane, ((fd, offset), stride)) in
                buffer.handles().zip(buffer.offsets()).zip(buffer.strides()).enumerate()
            {
                params.add(
                    fd,
                    u32::try_from(plane).unwrap_or(0),
                    offset,
                    stride,
                    (modifier >> 32) as u32,
                    modifier as u32,
                );
            }
            params.create(
                i32::try_from(size.width).unwrap_or(i32::MAX),
                i32::try_from(size.height).unwrap_or(i32::MAX),
                format.code as u32,
                zwp_linux_buffer_params_v1::Flags::empty(),
            );
        }
        self.gpu.state = DmabufPath::Ring(GpuRing {
            slots: GpuSlots::new(generation, SLOTS),
            buffers,
        });
    }

    /// The next buffer to present, from the GPU path when it can take the frame and from shared memory otherwise.
    fn next_buffer(&mut self) -> Option<(wl_buffer::WlBuffer, Taken)> {
        if let Some(found) = self.next_gpu_buffer() {
            return Some(found);
        }
        self.next_shm_buffer()
    }

    /// A GPU buffer holding the frame the renderer last drew, if the path is on and every buffer exists.
    fn next_gpu_buffer(&mut self) -> Option<(wl_buffer::WlBuffer, Taken)> {
        if !self.gpu_usable() {
            return None;
        }
        if matches!(self.gpu.state, DmabufPath::Unbuilt) {
            self.build_gpu_ring();
        }
        let DmabufPath::Ring(ring) = &mut self.gpu.state else {
            return None;
        };
        let slot = ring.slots.take()?;
        let presenter = self.gpu.presenter.clone()?;
        let (memory, buffer) = ring.buffers.get(slot)?;
        let Some(buffer) = buffer.clone() else {
            ring.slots.give_back(slot);
            return None;
        };
        let filled = match presenter.lock() {
            Ok(mut presenter) => presenter.fill(&mut self.renderer, memory),
            Err(_) => Err(super::present_dmabuf::PresentRefusal::NoDevice(
                "the presenter is poisoned".to_owned(),
            )),
        };
        if let Err(error) = filled {
            log::warn!(area = "nested", %error, "a frame could not be drawn into a GPU buffer, so this output presents through shared memory from now on");
            self.retire_gpu();
            return None;
        }
        Some((buffer, Taken::Gpu))
    }

    /// A shared-memory slot holding the frame, read back from the renderer.
    fn next_shm_buffer(&mut self) -> Option<(wl_buffer::WlBuffer, Taken)> {
        let Some(slot) = self.ring.take() else {
            // Every buffer is still attached; the parent is behind.
            log::debug!(area = "nested", "every buffer is in flight, so this frame waits");
            return None;
        };
        let released = u8::try_from(slot).unwrap_or(0);
        let shown = Size::new(self.pool.width, self.pool.height);
        // A supersampled output composed more pixels than the parent's buffer has: a GPU renderer averages them down itself, and
        // the software renderer, or a GPU pass that fails, leaves the average to the CPU.
        let averaged = if self.output.supersample == gnoblin_types::Scale::IDENTITY {
            None
        } else {
            self.renderer
                .downsampled(shown, gnoblin_types::Orientation::Normal)
                .ok()
        };
        let captured = match averaged {
            Some(image) => Ok(image),
            None => self.renderer.capture(true),
        };
        let image = match captured {
            Ok(image) if image.size() == shown => image,
            // The renderer composed at the factor; the parent's buffer is the mode.
            Ok(image) => image.downsample(shown),
            Err(error) => {
                log::warn!(area = "nested", ?error, "the frame could not be read back");
                self.ring.release(released);
                return None;
            }
        };
        if let Err(error) = self.write_slot(slot, &image) {
            log::warn!(
                area = "nested",
                ?error,
                "the frame could not be written into its buffer"
            );
            self.ring.release(released);
            return None;
        }
        let Some(buffer) = self.pool.buffers.get(slot).cloned() else {
            self.ring.release(released);
            return None;
        };
        Some((buffer, Taken::Shm))
    }

    /// The parent finished the frame this target presented.
    pub(crate) fn frame_done(&mut self) {
        self.frame = self.frame.callback();
    }

    /// Damages the whole output.
    ///
    /// It is called when the renderer's buffer is new, so a frame it held back is gone with it: the host is asked
    /// for the whole output again, and presenting the blank buffer in the meantime would show black.
    fn damage_whole(&mut self) {
        let size = self.output.logical_size();
        self.unpresented = false;
        self.damage.clear();
        self.damage.push(Rect::new(0, 0, size.width, size.height));
    }

    /// Writes the whole of `image` into `slot`.
    ///
    /// One `pwrite` of the whole slot rather than a loop over the damage: the readback
    /// has already copied the framebuffer once, a slot that is only partly filled is a
    /// frame a parent may draw with holes in it, and one system call beats six hundred.
    fn write_slot(&mut self, slot: usize, image: &Image) -> io::Result<()> {
        let Self {
            pool, scratch, format, ..
        } = self;
        let rows = usize::try_from(pool.height).unwrap_or(0);
        let length = pool.stride.saturating_mul(rows);
        if scratch.len() < length {
            scratch.resize(length, 0);
        }
        for row in 0..rows {
            let Some(source) = image
                .data()
                .get(row * image.stride()..row * image.stride() + pool.stride)
            else {
                // The readback is shorter than the buffer it was given: the frame is not
                // written rather than half written.
                return Err(io::Error::other("the readback is shorter than its buffer"));
            };
            let destination = &mut scratch[row * pool.stride..(row + 1) * pool.stride];
            let (pixels, remainder) = source.as_chunks::<4>();
            let (packed_rows, _) = destination.as_chunks_mut::<4>();
            debug_assert!(remainder.is_empty(), "a row is four bytes per pixel");
            for (pixel, out) in pixels.iter().zip(packed_rows.iter_mut()) {
                *out = packed(pixel, *format);
            }
        }
        pool.file.write_all_at(&scratch[..length], pool.offset(slot) as u64)
    }
}

impl GpuTarget for NestedTarget {
    fn parts(&mut self) -> TargetParts<'_> {
        let size = self.size();
        TargetParts {
            bounds: Rect::new(0, 0, size.width, size.height),
            scale: self.output.effective_scale(),
            renderer: &mut self.renderer,
            display: self.display.as_ref(),
        }
    }
}

impl Target for NestedTarget {
    fn size(&self) -> Size {
        self.output.logical_size()
    }

    fn scale(&self) -> Scale {
        self.output.effective_scale()
    }

    fn take_redraw(&mut self) -> bool {
        let rebuilt = self.recovery.take_redraw();
        self.renderer.take_redraw() || rebuilt
    }

    fn set_redraw_waker(&mut self, waker: gnoblin_render_frame::redraw::Waker) {
        self.recovery.set_waker(std::sync::Arc::clone(&waker));
        self.renderer.set_redraw_waker(waker);
    }

    fn draw(&mut self, frame: &OutputFrame) -> Result<(), RenderError> {
        let drawn = self.renderer.draw(frame, self.output.effective_scale());
        self.recovery.note(&drawn);
        drawn?;
        self.display = frame.has_secure().then(|| frame.clone());
        self.unpresented = true;
        Ok(())
    }

    fn present(&mut self, damage: &[Rect]) -> Present {
        self.present_frame(damage, None)
    }
}

impl NestedTarget {
    /// Presents the frame the host drew like [`Target::present`], and asks the parent for the presentation feedback of
    /// the commit through `feedback` when there is one: the host described the frame and queued its clients' requests,
    /// and the parent's answer is what it is told when the frame was shown ([`NestedTarget::next_presentation`]).
    pub(crate) fn present_frame(&mut self, damage: &[Rect], feedback: Option<&WpPresentation>) -> Present {
        let bounds = Rect::new(0, 0, self.size().width, self.size().height);
        // Damage accumulates until a frame actually reaches the parent: a frame that is
        // skipped would otherwise leave the parent showing what it replaced.
        self.damage
            .extend(damage.iter().filter_map(|rect| rect.intersection(bounds)));
        if self.frame.send().is_err() {
            // Named refusal: the parent has not answered the last frame, so this one is
            // not sent and nothing is written.
            return Present::Nothing;
        }
        let Some((buffer, taken)) = self.next_buffer() else {
            return Present::Nothing;
        };
        if self.damage.is_empty() {
            // The host said something changed without saying where, so everything is
            // repainted rather than a buffer committed with no damage at all.
            self.damage.push(bounds);
        }
        self.surface.attach(Some(&buffer), 0, 0);
        let planned = self.plan;
        if let Some(buffer_scale) = planned.buffer_scale
            && self.buffer_scale != BufferScaleState::Stated(buffer_scale)
        {
            self.surface.set_buffer_scale(buffer_scale);
            self.buffer_scale = BufferScaleState::Stated(buffer_scale);
        }
        let turn = self.output.orientation;
        if turn != self.stated_turn && self.surface.version() >= 2 {
            self.surface
                .set_buffer_transform(wire_transform(frame_buffer_transform(turn)));
            self.stated_turn = turn;
        }
        if let (Some(destination), Some(viewport)) = (planned.destination, self.viewport.as_ref()) {
            viewport.set_destination(
                i32::try_from(destination.width).unwrap_or(i32::MAX),
                i32::try_from(destination.height).unwrap_or(i32::MAX),
            );
        }
        for rect in &self.damage {
            let rect = scaled(*rect, self.output.scale);
            let width = i32::try_from(rect.width).unwrap_or(i32::MAX);
            let height = i32::try_from(rect.height).unwrap_or(i32::MAX);
            if self.surface.version() >= 4 {
                self.surface.damage_buffer(rect.x, rect.y, width, height);
            } else if turn == Orientation::Normal {
                self.surface.damage(rect.x, rect.y, width, height);
            } else {
                // Surface damage is stated on the turned window, which the frame's rectangles are not: the whole
                // surface is named instead.
                self.surface.damage(0, 0, i32::MAX, i32::MAX);
            }
        }
        // The callback is what asks the parent for the next frame; losing the handle
        // does not lose the event, because the object stays registered until the parent
        // answers it.
        let _callback = self.surface.frame(&self.qh, OutputKey(self.index));
        // The parent's feedback for this frame, when the host queued one: the host is told when the parent shows it.
        if let Some(presentation) = feedback {
            let serial = self.flights.begin(PRESENTATION_DEPTH);
            let _feedback = presentation.feedback(
                &self.surface,
                &self.qh,
                FeedbackKey {
                    index: self.index,
                    serial,
                },
            );
        }
        self.surface.commit();
        self.presented_at = Some(Instant::now());
        self.damage.clear();
        self.unpresented = false;
        self.frame = FrameWait::Awaiting;
        self.presents = self.presents.saturating_add(1);
        if matches!(taken, Taken::Gpu) {
            self.gpu.presents = self.gpu.presents.saturating_add(1);
        }
        Present::Rendered
    }
}

/// The pixels the renderer composes `buffer` on: the buffer times the supersample factor.
fn composed_size(buffer: Size, supersample: Scale) -> Size {
    Output::virtual_extent(DisplayMode::new(buffer.width, buffer.height, 0), supersample)
}

/// One logical rectangle in the buffer's pixels.
fn scaled(rect: Rect, scale: Scale) -> Rect {
    let x = physical_extent_signed(i64::from(rect.x), scale);
    let y = physical_extent_signed(i64::from(rect.y), scale);
    let right = physical_extent_signed(rect.right(), scale);
    let bottom = physical_extent_signed(rect.bottom(), scale);
    Rect::new(
        x,
        y,
        u32::try_from((right - x).max(1)).unwrap_or(1),
        u32::try_from((bottom - y).max(1)).unwrap_or(1),
    )
}

/// One axis of [`scaled`].
fn physical_extent_signed(value: i64, scale: Scale) -> i32 {
    let numerator = i128::from(value) * i128::from(scale.numerator());
    let divisor = i128::from(scale.denominator());
    let rounded = (numerator + divisor / 2) / divisor;
    i32::try_from(rounded).unwrap_or(if rounded < 0 { i32::MIN } else { i32::MAX })
}

/// A pixel of the RGBA8 readback in a `wl_shm` format's byte order.
///
/// The readback is RGBA8 in memory order; a `wl_shm` format is a native-endian 32-bit
/// value, so the bytes a buffer holds depend on the machine.
pub(super) fn packed(pixel: &[u8], format: wl_shm::Format) -> [u8; 4] {
    let alpha = if matches!(format, wl_shm::Format::Argb8888) {
        pixel.get(3).copied().unwrap_or(0xFF)
    } else {
        // `Xrgb8888` states the alpha byte is unused; an opaque value is what a
        // compositor that does read it should see.
        0xFF
    };
    let red = pixel.first().copied().unwrap_or(0);
    let green = pixel.get(1).copied().unwrap_or(0);
    let blue = pixel.get(2).copied().unwrap_or(0);
    #[cfg(target_endian = "little")]
    {
        // 0xAARRGGBB stored little-endian is B, G, R, A.
        [blue, green, red, alpha]
    }
    #[cfg(target_endian = "big")]
    {
        // 0xAARRGGBB stored big-endian is A, R, G, B.
        [alpha, red, green, blue]
    }
}

/// Rounds `bytes` up to [`SLOT_ALIGNMENT`].
fn align_up(bytes: usize) -> usize {
    let remainder = bytes % SLOT_ALIGNMENT;
    if remainder == 0 {
        bytes
    } else {
        bytes.saturating_add(SLOT_ALIGNMENT - remainder)
    }
}

/// A shared-memory file no other process can find.
///
/// It is created in the runtime directory under a name only this process chooses,
/// opened exclusively, and unlinked before the first pixel is written: the descriptor
/// is the only way to reach it afterwards, and the kernel reclaims it when the session
/// exits. `memfd_create` would skip the path entirely, but it is a raw syscall and this
/// crate forbids unsafe code.
pub(super) fn anonymous_file(length: usize) -> io::Result<File> {
    let path = runtime_directory().join(format!(
        "gnoblin-nested-{}-{}.shm",
        std::process::id(),
        POOL_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    // The file is reachable only through the descriptor from here on. A failure to
    // unlink is not fatal: the session still has its buffer, and the worst case is a
    // stale path in the runtime directory that the next counter avoids.
    if let Err(error) = std::fs::remove_file(&path) {
        log::debug!(area = "nested", ?error, path = %path.display(), "the buffer file was not unlinked");
    }
    file.set_len(u64::try_from(length).unwrap_or(u64::MAX))?;
    Ok(file)
}

/// Where a session's socket and buffers live.
fn runtime_directory() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// A frame send was refused because the parent has not answered the last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AlreadyAwaiting;

impl FrameWait {
    /// Sends a frame: `Idle` becomes `Awaiting`, `Awaiting` refuses with [`AlreadyAwaiting`].
    pub(crate) fn send(self) -> Result<Self, AlreadyAwaiting> {
        match self {
            Self::Idle => Ok(Self::Awaiting),
            Self::Awaiting => Err(AlreadyAwaiting),
        }
    }

    /// The parent's frame callback: `Awaiting` becomes `Idle`; a stray callback stays `Idle`.
    pub(crate) fn callback(self) -> Self {
        Self::Idle
    }
}

#[cfg(test)]
mod frame_wait_tests {
    use super::{AlreadyAwaiting, FrameWait};

    #[test]
    fn an_idle_target_sends_a_frame_and_awaits_it() {
        assert_eq!(FrameWait::Idle.send(), Ok(FrameWait::Awaiting));
    }

    #[test]
    fn an_awaiting_target_refuses_a_second_frame() {
        assert_eq!(FrameWait::Awaiting.send(), Err(AlreadyAwaiting));
    }

    #[test]
    fn the_callback_frees_an_awaiting_target() {
        assert_eq!(FrameWait::Awaiting.callback(), FrameWait::Idle);
    }

    #[test]
    fn a_stray_callback_leaves_an_idle_target_idle() {
        assert_eq!(FrameWait::Idle.callback(), FrameWait::Idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGICAL: Size = Size::new(800, 600);

    #[test]
    fn an_integral_scale_needs_no_viewport() {
        let planned = plan(LOGICAL, Scale::integral(2), true, true);
        assert_eq!(planned.physical, Size::new(1600, 1200));
        assert_eq!(planned.buffer_scale, Some(2));
        assert_eq!(
            planned.destination, None,
            "the buffer scale already states the logical size"
        );
    }

    #[test]
    fn a_fractional_scale_is_drawn_through_the_viewport() {
        let planned = plan(LOGICAL, Scale::new(3, 2), true, true);
        assert_eq!(planned.physical, Size::new(1200, 900));
        assert_eq!(
            planned.buffer_scale,
            Some(1),
            "a fractional scale cannot be a buffer scale"
        );
        assert_eq!(planned.destination, Some(LOGICAL));
    }

    #[test]
    fn a_parent_without_a_viewport_falls_back_to_a_whole_scale() {
        let planned = plan(LOGICAL, Scale::new(3, 2), false, true);
        assert_eq!(planned.physical, Size::new(1600, 1200), "three halves rounded to two");
        assert_eq!(planned.buffer_scale, Some(2));
        assert_eq!(planned.destination, None);
    }

    #[test]
    fn a_surface_without_a_buffer_scale_draws_at_one_to_one() {
        let planned = plan(LOGICAL, Scale::new(3, 2), true, false);
        assert_eq!(planned.physical, LOGICAL);
        assert_eq!(planned.buffer_scale, None);
        assert_eq!(planned.destination, None);
    }

    #[test]
    fn a_scale_of_one_is_a_buffer_of_the_logical_size() {
        let planned = plan(LOGICAL, Scale::IDENTITY, false, true);
        assert_eq!(planned.physical, LOGICAL);
        assert_eq!(planned.buffer_scale, Some(1));
    }

    #[test]
    fn a_turned_output_keeps_the_window_upright_and_turns_the_buffer() {
        // A window of 800x600 logical pixels at 1.5: the output turned a quarter composes 600x800 logical pixels.
        let output = Output::new(
            gnoblin_types::OutputId::new(1),
            "NESTED-1",
            DisplayMode::new(1200, 900, 60_000),
            Scale::new(3, 2),
        );
        let turned = output.clone().with_orientation(Orientation::Rotate90);
        assert_eq!(turned.logical_size(), Size::new(600, 800));
        let window = plan(LOGICAL, Scale::new(3, 2), true, true);
        assert_eq!(
            window.destination,
            Some(LOGICAL),
            "the viewport states the window, upright on the parent"
        );
        assert_eq!(window.physical, Size::new(1200, 900));
        assert_eq!(
            turned_buffer(&window, turned.orientation),
            Size::new(900, 1200),
            "the buffer is the frame, its axes exchanged"
        );
        assert_eq!(turned_buffer(&window, output.orientation), Size::new(1200, 900));
        assert_eq!(
            turned_buffer(&window, Orientation::Rotate180),
            Size::new(1200, 900),
            "a half turn keeps the axes"
        );
        // The parent shows the buffer turned back: the transform it is told is the inverse turn of a quarter turn,
        // and a reflection is its own.
        assert_eq!(
            wire_transform(frame_buffer_transform(Orientation::Rotate90)),
            wl_output::Transform::_270
        );
        assert_eq!(
            wire_transform(frame_buffer_transform(Orientation::Flipped90)),
            wl_output::Transform::Flipped90
        );
    }

    #[test]
    fn a_chosen_size_is_drawn_at_its_own_pixels() {
        let chosen = Size::new(1920, 1080);
        let one = exact_plan(chosen, Scale::IDENTITY, true, true).expect("any size at scale one");
        assert_eq!(
            (one.physical, one.buffer_scale, one.destination),
            (chosen, Some(1), None)
        );
        assert_eq!(one.logical(), chosen);

        let two = exact_plan(chosen, Scale::integral(2), false, true).expect("an even size at scale two");
        assert_eq!((two.physical, two.buffer_scale), (chosen, Some(2)));
        assert_eq!(
            two.logical(),
            Size::new(960, 540),
            "the window is the pixels over the parent's scale"
        );

        let half = exact_plan(chosen, Scale::new(3, 2), true, true).expect("a viewport states any size");
        assert_eq!((half.physical, half.buffer_scale), (chosen, Some(1)));
        assert_eq!(half.logical(), Size::new(1280, 720));

        let odd = Size::new(1921, 1081);
        assert_eq!(
            exact_plan(odd, Scale::integral(2), true, true).map(|plan| (plan.physical, plan.destination)),
            Some((odd, Some(Size::new(961, 541)))),
            "an odd size at a whole scale goes through the viewport"
        );
        assert_eq!(
            exact_plan(odd, Scale::integral(2), false, true),
            None,
            "without a viewport an odd size cannot be shown one to one at scale two"
        );
        assert_eq!(
            exact_plan(odd, Scale::new(3, 2), false, true),
            None,
            "nor at three halves, which such a parent rounds to two"
        );
        let old = exact_plan(odd, Scale::integral(2), false, false).expect("a surface with no buffer scale");
        assert_eq!((old.physical, old.logical()), (odd, odd));
    }

    #[test]
    fn a_rounded_logical_size_comes_back_as_the_same_logical_size() {
        // The output's mode is physical, so the logical size is derived from it again:
        // a scale that does not divide evenly must not drift by a pixel.
        for width in 800..=810 {
            let logical = Size::new(width, 600);
            let planned = plan(logical, Scale::new(3, 2), true, true);
            assert_eq!(
                Scale::new(3, 2).logical_size(planned.physical),
                logical,
                "{width} logical pixels at three halves"
            );
        }
    }

    #[test]
    fn damage_is_stated_in_the_buffer_pixels_of_a_fractional_scale() {
        assert_eq!(
            scaled(Rect::new(0, 0, 100, 50), Scale::new(3, 2)),
            Rect::new(0, 0, 150, 75)
        );
        assert_eq!(
            scaled(Rect::new(10, 20, 100, 50), Scale::integral(2)),
            Rect::new(20, 40, 200, 100)
        );
    }

    #[test]
    fn a_pixel_is_packed_in_the_byte_order_of_its_format() {
        // Opaque orange: R 255, G 128, B 64, A 255.
        let pixel = [255, 128, 64, 255];
        let argb = packed(&pixel, wl_shm::Format::Argb8888);
        let xrgb = packed(&pixel, wl_shm::Format::Xrgb8888);
        assert_eq!(argb[3], 255, "Argb8888 keeps the frame's alpha");
        assert_eq!(xrgb[3], 255, "Xrgb8888 states an opaque alpha byte");
        #[cfg(target_endian = "little")]
        {
            assert_eq!(argb, [64, 128, 255, 255], "B, G, R, A on a little-endian machine");
        }
    }

    #[test]
    fn a_slot_is_aligned_to_a_page() {
        assert_eq!(align_up(4096), 4096);
        assert_eq!(align_up(4097), 8192);
        assert_eq!(align_up(0), 0);
    }
}

#[cfg(test)]
mod ring_tests {
    use super::Ring;

    #[test]
    fn a_slot_in_flight_is_not_taken_twice() {
        let mut ring = Ring::new(2);
        assert_eq!(ring.take(), Some(0));
        assert_eq!(ring.take(), Some(1), "the next frame goes to the other buffer");
        assert_eq!(ring.take(), None, "and a third has nowhere to go");
    }

    #[test]
    fn a_released_slot_is_taken_again() {
        let mut ring = Ring::new(2);
        let slot = ring.take().expect("a free slot");
        ring.release(u8::try_from(slot).unwrap_or(0));
        assert_eq!(ring.available(), 2);
        assert_eq!(ring.take(), Some(0), "the released buffer is the next one used");
    }

    #[test]
    fn a_release_outside_the_ring_is_ignored() {
        let mut ring = Ring::new(2);
        let _ = ring.take();
        ring.release(9);
        assert_eq!(
            ring.available(),
            1,
            "a release for a slot this ring never had frees nothing"
        );
    }

    #[test]
    fn a_full_ring_presents_nothing() {
        let mut ring = Ring::new(2);
        assert!(!ring.is_full());
        let _ = ring.take();
        let _ = ring.take();
        assert!(ring.is_full());
        assert_eq!(ring.take(), None);
    }
}
