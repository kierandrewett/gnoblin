//! The headless backend: a virtual output, no DRM, no GPU, no session.
//!
//! This is the backend CI and the integration tests run. It exists so protocol
//! behaviour can be exercised end to end — a real client, a real socket, the real
//! handlers, real pixels — on a machine with no display, and so the compositor has
//! one backend that starts anywhere.
//!
//! Each output owns an [`AnyRenderer`] drawing into an offscreen buffer, software unless the
//! configuration says otherwise, so a headless session produces the same pixels a DRM
//! session would: the difference is that nothing is scanned out, which is why
//! [`HeadlessTarget::present`] reports
//! [`Present::Nothing`] while still keeping the clipped damage of each present. The
//! buffer is what [`Backend::screenshot`] reads back.
//!
//! The virtual output's size is settable, which is how a test drives a mode change
//! and runs a session at a fixed size.
//!
//! ## Choosing the renderer
//!
//! [`HeadlessConfig`] holds the [`RendererKind`] every output draws with: software
//! (the default and the reference), [`Gles`] (the same frame drawn on a surfaceless GLES
//! context, the GPU path) or Vulkan (`gnoblin_render_vulkan::Vulkan`, behind the `vulkan` feature). The
//! `compositor.renderer` setting reaches this through [`HeadlessConfig::from_setting`], and
//! `auto` means [`RendererKind::AUTO`]. This file only holds the choice: building and
//! driving the renderer is [`AnyRenderer`]'s job.
//!
//! ## Driving a backend the session owns
//!
//! Once a session owns its backend a caller cannot reach it any more, so a test that
//! needs a hotplug, an unplug or a frame that is not presented holds a
//! [`HeadlessHandle`] taken before the session starts. The handle queues its requests
//! and [`Backend::dispatch`] applies them, which is the same path a DRM backend's udev
//! source takes when a monitor is plugged in: the compositor learns about it as a
//! [`BackendEvent`] and never as a call into the backend.
//!
//! A held present is a frame the backend did not put on the output: the host is not
//! asked to describe one and nothing is drawn. It exists because presentation is what
//! a locked session waits for — the lock may report itself locked only after every
//! output has drawn its cover — and a test can prove that by never presenting one.
//!
//! # Failure modes
//!
//! 1. **A frame is drawn on a target whose renderer was never created.** Constructing
//!    an output creates its buffer, and construction fails rather than deferring the
//!    failure to the first frame: see `# Panics` on [`Headless::push_output`].
//! 2. **A resize keeps the old pixels.** A mode change replaces the buffer, so the
//!    next frame is drawn against a buffer that holds nothing and the target counts a
//!    present with the new extent: `a_resize_replaces_the_pixels`.
//! 3. **The GPU device is lost and the output never draws again.** A target whose draw returns
//!    [`RenderError::Lost`] draws nothing more; the backend's `render` rebuilds its renderer on a new device
//!    (paced by [`crate::render::recovery::RebuildPacing`]) and asks the host to draw the whole output once it
//!    is back: `a_lost_renderer_is_rebuilt_and_the_whole_output_drawn_again`.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use gnoblin_types::{DeviceId, Orientation, OutputId, Rect, Scale, Size};
use smithay::reexports::calloop::LoopHandle;

use gnoblin_output::DisplayMode;

use gnoblin_config::RendererChoice;

use crate::devkit_link::DevkitLink;
use crate::gpu::{DmabufHub, GpuTarget, TargetParts};
use crate::input_settings::{DeviceBook, Setting, VirtualDevice};
use crate::log;
use crate::loop_wake::{LoopWake, Queued};
use crate::render::recovery::Recovery;
use crate::render::renderer::{AnyRenderer, GpuShare, RendererKind};
use crate::{
    Backend, BackendError, BackendEvent, Capabilities, DmabufCopy, DmabufCopyError, DmabufImportError, DmabufProvider,
    DmabufSource, GammaRamp, Host, InputEvent, InputSource, Output, OutputControls, Present, Retirement, Target,
};
use gnoblin_render_frame::colour::HdrLevels;
use gnoblin_render_frame::error::RenderError;
use gnoblin_render_frame::frame::{OutputFrame, SecureTreatment};
use gnoblin_render_frame::image::Image;
#[cfg(feature = "gles")]
use gnoblin_render_gles::Gles;

/// The number of entries in each gamma table a headless output has.
///
/// The size the kernel's legacy gamma interface uses for an ordinary CRTC, so a client that
/// sizes its ramp from the advertised size takes the same path it would on hardware.
pub const HEADLESS_GAMMA_SIZE: u32 = 256;

/// The colour state a headless backend was asked to apply, shared with its handle so a test
/// can read what reached the virtual hardware.
#[derive(Debug, Default)]
struct HeadlessControl {
    /// The gamma tables loaded per output, one per channel. No entry means the identity ramp.
    gamma: HashMap<OutputId, [Vec<u16>; 3]>,
    /// The power state set per output. No entry means the output is on.
    power: HashMap<OutputId, bool>,
    /// Mode changes still allowed before one is refused, or `None` for no injected failure. The refusal happens once:
    /// a rollback that follows it must succeed, or a test could not tell a restore from a stuck output.
    configure_budget: Option<u32>,
    /// The virtual devices the session's tests announced, each holding the settings the document gave it.
    input: DeviceBook<VirtualDevice>,
}

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The size a fresh headless session starts at.
///
/// Large enough that the window manager's default 800x600 window fits with room
/// for placement, and small enough that a test's screenshots and damage lists stay
/// readable.
pub const DEFAULT_MODE: DisplayMode = DisplayMode::new(1024, 768, 60_000);

/// The connector name the first virtual output gets.
///
/// It is a real connector-shaped name rather than a made-up one so that a
/// configuration document can address it and a log line reads like a session.
pub const DEFAULT_CONNECTOR: &str = "HEADLESS-1";

/// The levels a virtual output is driven at in HDR10 (it has no monitor to ask): a 1000 cd/m² display whose black is
/// 0.05 cd/m², SDR white where the configuration puts it.
pub const VIRTUAL_HDR: (u32, u32) = (500, 1000);

/// Why a headless output drawn by the software renderer stays SDR.
const SOFTWARE_HDR: &str = "it is drawn in software, which composes every output in SDR";

/// What a headless session starts with.
///
/// It is a value rather than a set of arguments so a caller that will grow properties — a
/// target scale, a connector name — keeps one name for "how this session starts" and one
/// place to add them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct HeadlessConfig {
    /// The renderer every output draws with.
    pub renderer: RendererKind,
    /// What a capture draws in place of a secure layer.
    pub secure_treatment: SecureTreatment,
}

impl HeadlessConfig {
    /// The default configuration: one virtual output on the software path.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same configuration on the GLES path.
    #[must_use]
    pub fn gles() -> Self {
        Self {
            renderer: RendererKind::Gles,
            ..Self::default()
        }
    }

    /// The same configuration on the Vulkan path.
    #[must_use]
    pub fn vulkan() -> Self {
        Self {
            renderer: RendererKind::Vulkan,
            ..Self::default()
        }
    }

    /// The configuration a `compositor.renderer` setting selects.
    #[must_use]
    pub fn from_setting(setting: RendererChoice) -> Self {
        Self {
            renderer: RendererKind::from_setting(setting),
            ..Self::default()
        }
    }
}

/// A virtual output: an offscreen buffer, its damage and its present count.
///
/// The damage it keeps is clipped to its own extent, so a test can prove that a
/// window hanging off the output produced damage inside the output and nothing
/// outside it, and the software renderer relies on the same clipping.
pub struct HeadlessTarget {
    /// The logical size, which is what the compositor lays out against.
    size: Size,
    /// The physical size of the offscreen buffer.
    physical: Size,
    scale: Scale,
    presents: u64,
    damage: Vec<Rect>,
    renderer: AnyRenderer,
    /// The frame last drawn, kept only when it has a secure layer, so a capture can mask it.
    display: Option<OutputFrame>,
    /// Whether the renderer's device was lost, and when it is rebuilt.
    recovery: Recovery,
    /// Whether the output's signal changed since it was last drawn, so the next frame draws all of it.
    repaint: bool,
}

impl std::fmt::Debug for HeadlessTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HeadlessTarget")
            .field("size", &self.size)
            .field("physical", &self.physical)
            .field("scale", &self.scale)
            .field("presents", &self.presents)
            .field("damage", &self.damage)
            .field("renderer", &self.renderer())
            .finish_non_exhaustive()
    }
}

impl HeadlessTarget {
    /// A target of the given mode and scale, with no supersampling.
    ///
    /// # Errors
    ///
    /// [`RenderError`] when the size covers no pixels or the software renderer
    /// cannot be created, which means the session cannot draw at all.
    pub fn new(mode: DisplayMode, scale: Scale) -> Result<Self, RenderError> {
        Self::with_renderer(RendererKind::Software, mode, scale, Scale::IDENTITY)
    }

    /// A target of the given mode, scale and supersample factor, drawn by the given renderer.
    ///
    /// The buffer is the mode times the factor and the target composes at the scale times the factor, so the
    /// logical size is the same at every factor.
    ///
    /// # Errors
    ///
    /// [`RenderError::Degenerate`] when the mode covers no pixels, and
    /// [`RenderError::Unavailable`] when the renderer cannot be created on this machine —
    /// which for [`RendererKind::Gles`] means no surfaceless EGL context.
    pub fn with_renderer(
        kind: RendererKind,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
    ) -> Result<Self, RenderError> {
        Self::with_shared_gpu(kind, mode, scale, supersample, &mut GpuShare::default())
    }

    /// [`HeadlessTarget::with_renderer`] on the GPU `gpu` holds, so the outputs of one backend share a Vulkan device.
    ///
    /// # Errors
    ///
    /// As [`HeadlessTarget::with_renderer`].
    pub fn with_shared_gpu(
        kind: RendererKind,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
        gpu: &mut GpuShare,
    ) -> Result<Self, RenderError> {
        let physical = Output::virtual_extent(mode, supersample);
        let size = mode.logical_size(gnoblin_types::Orientation::Normal, scale);
        Ok(Self {
            size,
            physical,
            scale: scale.product(supersample),
            presents: 0,
            damage: Vec::new(),
            renderer: AnyRenderer::new_sharing(kind, physical, gpu)?,
            display: None,
            recovery: Recovery::default(),
            repaint: false,
        })
    }

    /// Puts a renderer of the same kind and size on the GPU `gpu` holds in place of one whose device was lost: a new
    /// device, since a lost one is dropped from the share. The new target holds no pixels.
    ///
    /// # Errors
    ///
    /// As [`HeadlessTarget::with_shared_gpu`]; the lost renderer is kept.
    fn rebuild(&mut self, gpu: &mut GpuShare) -> Result<(), RenderError> {
        self.renderer = AnyRenderer::new_sharing(self.renderer.kind(), self.physical, gpu)?;
        self.display = None;
        self.damage.clear();
        Ok(())
    }

    /// The renderer this target draws with.
    #[must_use]
    pub fn renderer(&self) -> RendererKind {
        self.renderer.kind()
    }

    /// The GLES renderer, when this target draws with one.
    ///
    /// A test that wants the draw counter or a shader error reaches the renderer through
    /// this; the other renderers answer [`None`], because a question about a GL device has no
    /// answer without one.
    #[cfg(feature = "gles")]
    #[must_use]
    pub fn gles(&mut self) -> Option<&mut Gles> {
        self.renderer.gles_mut()
    }

    /// Gives back every View texture this target's renderer holds.
    pub fn release_views(&mut self) {
        GpuTarget::release_views(self);
    }

    /// Gives back what this target's renderer holds only between frames.
    pub fn release_scratch(&mut self) {
        self.renderer.release_scratch();
    }

    /// How many frames the target was asked to present.
    #[must_use]
    pub fn presents(&self) -> u64 {
        self.presents
    }

    /// The clipped damage of the last present, in the target's logical space.
    #[must_use]
    pub fn damage(&self) -> &[Rect] {
        &self.damage
    }

    /// The physical size of the offscreen buffer.
    #[must_use]
    pub fn physical_size(&self) -> Size {
        self.physical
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

    /// Reads the offscreen buffer back, with each secure layer drawn as `treatment` says.
    ///
    /// # Errors
    ///
    /// [`RenderError::Failed`] when pixman cannot copy the buffer out.
    pub fn capture(&mut self, with_cursor: bool, treatment: SecureTreatment) -> Result<Image, RenderError> {
        self.read_back(with_cursor, treatment)
    }

    /// The target's whole extent as a rectangle, for clipping.
    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.size.width, self.size.height)
    }

    /// Replaces the target's extent and buffer after a mode, scale, supersample or orientation change. A turned
    /// output is composed upright in its turned space; a headless output has no display to turn it back for, so its
    /// picture is that composed frame.
    fn resize(
        &mut self,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
        orientation: Orientation,
    ) -> Result<(), RenderError> {
        let physical = Output::composed_extent(mode, orientation, supersample);
        self.renderer.resize(physical)?;
        self.physical = physical;
        self.size = mode.logical_size(orientation, scale);
        self.scale = scale.product(supersample);
        self.damage.clear();
        Ok(())
    }
}

impl GpuTarget for HeadlessTarget {
    fn parts(&mut self) -> TargetParts<'_> {
        TargetParts {
            bounds: self.bounds(),
            scale: self.scale,
            renderer: &mut self.renderer,
            display: self.display.as_ref(),
        }
    }
}

impl Target for HeadlessTarget {
    fn size(&self) -> Size {
        self.size
    }

    fn scale(&self) -> Scale {
        self.scale
    }

    fn take_redraw(&mut self) -> bool {
        let rebuilt = self.recovery.take_redraw();
        let repaint = std::mem::take(&mut self.repaint);
        self.renderer.take_redraw() || rebuilt || repaint
    }

    fn set_redraw_waker(&mut self, waker: gnoblin_render_frame::redraw::Waker) {
        self.recovery.set_waker(Arc::clone(&waker));
        self.renderer.set_redraw_waker(waker);
    }

    fn draw(&mut self, frame: &OutputFrame) -> Result<(), RenderError> {
        let drawn = self.renderer.draw(frame, self.scale);
        self.recovery.note(&drawn);
        drawn?;
        self.display = frame.has_secure().then(|| frame.clone());
        Ok(())
    }

    fn present(&mut self, damage: &[Rect]) -> Present {
        self.presents = self.presents.saturating_add(1);
        self.damage.clear();
        let bounds = self.bounds();
        self.damage
            .extend(damage.iter().filter_map(|rect| rect.intersection(bounds)));
        // Nothing is scanned out and no buffer is swapped, so the frame is complete
        // without a present. Saying otherwise would make a test believe a display is
        // attached.
        Present::Nothing
    }
}

/// The input queue a headless session delivers from.
///
/// A test pushes events into it and the compositor drains it through
/// [`Backend::dispatch`], so the synthetic path is the same path a libinput device
/// will take. The queue belongs to the backend and not to an output, so events
/// survive every output going away.
#[derive(Clone, Default, Debug)]
pub struct HeadlessInput {
    queue: VecDeque<InputEvent>,
}

impl HeadlessInput {
    /// Queues an event for the next dispatch.
    pub fn push(&mut self, event: InputEvent) {
        self.queue.push_back(event);
    }

    /// How many events are waiting.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Whether no event is waiting.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

impl InputSource for HeadlessInput {
    fn next_event(&mut self) -> Option<InputEvent> {
        self.queue.pop_front()
    }
}

/// What a [`HeadlessHandle`] asked the backend to do.
///
/// The list is drained by [`Backend::dispatch`], so every request takes the same path
/// a device event does and the compositor sees only its [`BackendEvent`]s.
#[derive(Debug, Default)]
struct HeadlessRequests {
    /// The presentation state the caller last set, if it set one.
    present: Option<bool>,
    /// Outputs to connect, with the connector, mode, scale and EDID identity to connect them at.
    connect: Vec<(String, DisplayMode, Scale, Option<String>)>,
    /// Outputs to disconnect.
    disconnect: Vec<OutputId>,
    /// Outputs to give a new mode and scale, as a monitor's mode change does.
    resize: Vec<(OutputId, DisplayMode, Scale)>,
    /// Whether the person ended the session through the backend's own surface.
    end_session: bool,
    /// Whether the thing driving the backend went away.
    lose_device: bool,
    /// Input events to deliver on the next dispatch, as if a device had produced them.
    input: Vec<InputEvent>,
}

/// A caller's control over a headless backend a session already owns.
///
/// A test takes one with [`Headless::handle`] before handing the backend to a server,
/// and then hotplugs, unplugs or withholds presentation from its own thread while the
/// session runs. Every request wakes the session's loop, which applies it in its next turn.
#[derive(Clone, Debug)]
pub struct HeadlessHandle {
    requests: Arc<Mutex<HeadlessRequests>>,
    control: Arc<Mutex<HeadlessControl>>,
    /// What wakes the loop the backend is registered in, once it is.
    wake: Arc<LoopWake>,
}

impl HeadlessHandle {
    /// Queues an input event for the next dispatch, as a device of the session would produce it. A
    /// [`InputEvent::DeviceAdded`] announces a virtual device, which the document's `input` section
    /// configures like a hardware device ([`HeadlessHandle::device_settings`]).
    pub fn push_input(&self, event: InputEvent) {
        self.requests().input.push(event);
    }

    /// Connects a new output on the next dispatch.
    ///
    /// # Errors
    ///
    /// [`BackendError::DegenerateMode`] when the mode covers no pixels; nothing is
    /// queued then, because an output that can show nothing is not an output.
    pub fn connect_output(&self, connector: &str, mode: DisplayMode, scale: Scale) -> Result<(), BackendError> {
        if mode.width == 0 || mode.height == 0 {
            return Err(BackendError::DegenerateMode {
                width: mode.width,
                height: mode.height,
            });
        }
        self.requests().connect.push((connector.to_owned(), mode, scale, None));
        Ok(())
    }

    /// [`Self::connect_output`] for a monitor that reports an EDID identity, so a saved profile can tell it from
    /// another monitor on the same connector.
    ///
    /// # Errors
    ///
    /// [`BackendError::DegenerateMode`] when the mode covers no pixels.
    pub fn connect_identified_output(
        &self,
        connector: &str,
        mode: DisplayMode,
        scale: Scale,
        identity: &str,
    ) -> Result<(), BackendError> {
        if mode.width == 0 || mode.height == 0 {
            return Err(BackendError::DegenerateMode {
                width: mode.width,
                height: mode.height,
            });
        }
        self.requests()
            .connect
            .push((connector.to_owned(), mode, scale, Some(identity.to_owned())));
        Ok(())
    }

    /// Makes the mode change after the next `allowed` ones fail once, as a driver that refuses a modeset half way
    /// through a configuration does. The change that fails and every one after it behave as before.
    pub fn refuse_configure_after(&self, allowed: u32) {
        locked(&self.control).configure_budget = Some(allowed);
    }

    /// Connects a 60 Hz output of `width` by `height` at scale one on the next dispatch: the output a test that needs
    /// no particular mode or scale asks for.
    ///
    /// # Errors
    ///
    /// [`BackendError::DegenerateMode`] when either side is zero.
    pub fn connect_virtual_output(&self, connector: &str, width: u32, height: u32) -> Result<(), BackendError> {
        self.connect_output(connector, DisplayMode::new(width, height, 60_000), Scale::integral(1))
    }

    /// Disconnects an output on the next dispatch.
    pub fn disconnect_output(&self, output: OutputId) {
        self.requests().disconnect.push(output);
    }

    /// Gives an output a new mode and scale on the next dispatch, keeping its supersample factor, as a monitor that
    /// switches resolution (or a nested window that is resized) does. An output that is gone by then is not resized.
    ///
    /// # Errors
    ///
    /// [`BackendError::DegenerateMode`] when the mode covers no pixels; nothing is queued then.
    pub fn resize_output(&self, output: OutputId, mode: DisplayMode, scale: Scale) -> Result<(), BackendError> {
        if mode.width == 0 || mode.height == 0 {
            return Err(BackendError::DegenerateMode {
                width: mode.width,
                height: mode.height,
            });
        }
        self.requests().resize.push((output, mode, scale));
        Ok(())
    }

    /// Ends the session as closing the last window of a nested one does: the backend reports
    /// [`BackendEvent::SessionEnded`] on the next dispatch.
    pub fn end_session(&self) {
        self.requests().end_session = true;
    }

    /// Loses the device that drives the backend, as a nested session's parent dying does: every output is gone and
    /// the backend reports [`BackendEvent::Disconnected`] once, on the next dispatch.
    pub fn lose_device(&self) {
        self.requests().lose_device = true;
    }

    /// Stops presenting frames, or resumes.
    ///
    /// A held frame is one the backend did not put on the output: the host is not asked
    /// to describe it and nothing is drawn, so a lock waiting for a presented cover
    /// keeps waiting.
    pub fn hold_presents(&self, hold: bool) {
        self.requests().present = Some(!hold);
    }

    /// The request queue, locked for writing; the loop is woken when the guard is dropped.
    fn requests(&self) -> Queued<'_, HeadlessRequests> {
        Queued::new(self.requests.lock().unwrap_or_else(PoisonError::into_inner), &self.wake)
    }

    /// The gamma tables last loaded on `output`, one per channel, or [`None`] when it is at
    /// the identity ramp.
    #[must_use]
    pub fn applied_gamma(&self, output: OutputId) -> Option<[Vec<u16>; 3]> {
        locked(&self.control).gamma.get(&output).cloned()
    }

    /// Whether `output` is on. An output is on until a client switches it off.
    #[must_use]
    pub fn power(&self, output: OutputId) -> bool {
        locked(&self.control).power.get(&output).copied().unwrap_or(true)
    }

    /// The settings the document's `input` section gave a virtual device, in a fixed order, or `None` for a
    /// device nobody announced (or that was removed).
    ///
    /// A headless session has no hardware, so the settings are recorded where a hardware backend would send
    /// them to libinput: the same section reaches the same devices through the same rules.
    #[must_use]
    pub fn device_settings(&self, device: DeviceId) -> Option<Vec<Setting>> {
        let control = locked(&self.control);
        control
            .input
            .device(device)
            .map(|held| held.settings().cloned().collect())
    }
}

/// A headless backend: the outputs it drives and the events it has to report.
pub struct Headless {
    /// The outputs, and the target for each one, kept in step by every method that
    /// changes them. They are parallel vectors rather than a map so that
    /// [`Backend::outputs`] can hand out a slice in connection order.
    outputs: Vec<Output>,
    targets: Vec<HeadlessTarget>,
    /// State changes waiting for the next dispatch, at most one per output so a
    /// resize storm cannot queue stale sizes.
    pending: Vec<BackendEvent>,
    input: HeadlessInput,
    /// The frame description the host fills, kept here so a steady frame allocates
    /// nothing.
    frame: OutputFrame,
    /// The requests a [`HeadlessHandle`] queued, and the shared queue itself.
    requests: Arc<Mutex<HeadlessRequests>>,
    /// Whether [`Backend::render`] presents the frame it drew.
    presenting: bool,
    /// The next output identity. A counter, not the table length, so a hotplug after an
    /// unplug cannot name an output that already exists.
    next_output: u64,
    /// The renderer every output this backend connects draws with.
    renderer: RendererKind,
    /// What the outputs share on the GPU: one Vulkan device for every output this backend connects.
    gpu: GpuShare,
    /// What a capture draws in place of a secure layer, from the session's configuration.
    secure_treatment: SecureTreatment,
    /// The gamma and power state last applied, shared with the handle a test holds.
    control: Arc<Mutex<HeadlessControl>>,
    /// What wakes the session's loop for a request a [`HeadlessHandle`] queued, once the backend is registered in it.
    wake: Arc<LoopWake>,
    /// What clients were offered of a GPU buffer, and the stand-in importer a test may install.
    dmabuf: DmabufHub,
    /// The devkit this session is shown in, when the devkit started it: each output's frames go to it and its window's
    /// input comes from it ([`crate::devkit_link`]). Without one nothing is shown, as on any headless session.
    link: Option<DevkitLink>,
}

impl std::fmt::Debug for Headless {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Headless")
            .field("outputs", &self.outputs)
            .field("targets", &self.targets.len())
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl Default for Headless {
    fn default() -> Self {
        Self::new()
    }
}

impl Headless {
    /// A backend with one virtual output at [`DEFAULT_MODE`].
    ///
    /// # Panics
    ///
    /// Panics if the virtual output's offscreen buffer cannot be created, which on a
    /// working system means the allocation failed. A headless session exists to draw,
    /// so a backend that cannot is not a session that can limp along.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(HeadlessConfig::default()).expect("a headless session with a software renderer")
    }

    /// A backend with one virtual output, drawn by the renderer `config` selects.
    ///
    /// # Errors
    ///
    /// [`RenderError::Unavailable`] when the selected renderer cannot be created on this
    /// machine: [`RendererKind::Gles`] asks for a surfaceless EGL context, and a headless
    /// session that cannot draw is better refused here than left to fail on its first frame.
    pub fn with_config(config: HeadlessConfig) -> Result<Self, RenderError> {
        let mut backend = Self::empty();
        backend.renderer = config.renderer;
        backend.secure_treatment = config.secure_treatment;
        backend.try_push_output(DEFAULT_CONNECTOR, DEFAULT_MODE, Scale::integral(1), None)?;
        Ok(backend)
    }

    /// A backend with no outputs.
    ///
    /// A compositor started like this has no monitor to place a window on, which is
    /// the case the window manager refuses with `Rejection::NoOutput`; starting is
    /// still allowed, because an output can arrive later.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            outputs: Vec::new(),
            targets: Vec::new(),
            pending: Vec::new(),
            input: HeadlessInput::default(),
            frame: OutputFrame::new(),
            requests: Arc::new(Mutex::new(HeadlessRequests::default())),
            presenting: true,
            next_output: 0,
            renderer: RendererKind::default(),
            gpu: GpuShare::default(),
            secure_treatment: SecureTreatment::default(),
            control: Arc::new(Mutex::new(HeadlessControl::default())),
            wake: Arc::new(LoopWake::default()),
            dmabuf: DmabufHub::default(),
            link: None,
        }
    }

    /// Another device's answers to the dmabuf questions, in place of this session's renderers'.
    ///
    /// A session with no GPU can serve `zwp_linux_dmabuf_v1` this way: the protocol layer is the
    /// real one and only the importer is the provider's. A test uses it where no device exists; see
    /// `crates/gnoblin-wayland/tests/dmabuf.rs`.
    #[must_use]
    pub fn with_dmabuf_provider(mut self, provider: Box<dyn DmabufProvider>) -> Self {
        self.dmabuf = DmabufHub::with_provider(provider);
        self
    }

    /// Shows the outputs in the devkit at the other end of `link`, and takes its window's input
    /// ([`crate::devkit_link`]).
    #[must_use]
    pub fn with_devkit_link(mut self, link: DevkitLink) -> Self {
        self.link = Some(link);
        self
    }

    /// Imports `dmabuf` after the checks that need no driver: a format and modifier the clients
    /// were not offered, and a plane count the modifier cannot have.
    fn import(&mut self, dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf) -> Result<(), DmabufImportError> {
        self.dmabuf.import(self.targets.first_mut(), dmabuf)
    }

    /// Copies `source` into `dmabuf`, after the checks that need no driver: a format and modifier a capture did not
    /// offer, and a plane count the modifier cannot have.
    fn copy_into_dmabuf(
        &mut self,
        source: DmabufSource<'_>,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
        copy: DmabufCopy,
    ) -> Result<(), DmabufCopyError> {
        let target = match &source {
            DmabufSource::Frame { output, .. } => self.index(*output).and_then(|index| self.targets.get_mut(index)),
            DmabufSource::Picture(_) => self.targets.first_mut(),
        };
        self.dmabuf.copy(self.secure_treatment, target, source, dmabuf, copy)
    }

    /// Reads a client's GPU buffer back as a picture.
    fn read_from_dmabuf(
        &mut self,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> Result<Image, DmabufCopyError> {
        self.dmabuf.read(self.targets.first_mut(), dmabuf)
    }

    /// A handle that can hotplug, unplug and withhold presentation after a session has
    /// taken this backend.
    #[must_use]
    pub fn handle(&self) -> HeadlessHandle {
        HeadlessHandle {
            requests: Arc::clone(&self.requests),
            control: Arc::clone(&self.control),
            wake: Arc::clone(&self.wake),
        }
    }

    /// Adds an output and its target.
    ///
    /// # Panics
    ///
    /// Panics if `mode` covers no pixels, or if the backend's renderer cannot create an
    /// offscreen buffer for it. A renderer this machine cannot create at all is refused by
    /// [`Headless::with_config`], so this panic means the allocation failed. The constructor is for callers that have a size to hand; a runtime
    /// request goes through [`Self::resize`], which reports the same problems as a
    /// [`BackendError`].
    pub fn push_output(&mut self, connector: &str, mode: DisplayMode, scale: Scale) {
        self.try_push_output(connector, mode, scale, None)
            .expect("a virtual output whose renderer this machine can create");
    }

    /// [`Self::push_output`], reporting a renderer that cannot be created instead of panicking.
    ///
    /// # Errors
    ///
    /// [`RenderError`] when the renderer cannot create the output's buffer. The backend is
    /// unchanged in that case.
    ///
    /// # Panics
    ///
    /// Panics if `mode` covers no pixels.
    fn try_push_output(
        &mut self,
        connector: &str,
        mode: DisplayMode,
        scale: Scale,
        identity: Option<String>,
    ) -> Result<(), RenderError> {
        assert!(
            mode.width > 0 && mode.height > 0,
            "a mode that covers no pixels cannot be an output: {mode:?}"
        );
        let target = HeadlessTarget::with_shared_gpu(self.renderer, mode, scale, Scale::IDENTITY, &mut self.gpu)?;
        let id = OutputId::new(self.next_output);
        self.next_output = self.next_output.saturating_add(1);
        let output = Output::new(id, connector, mode, scale).with_identity(identity);
        self.outputs.push(output.clone());
        self.targets.push(target);
        self.pending.push(BackendEvent::OutputConnected(output));
        Ok(())
    }

    /// Removes an output and its target, reporting the change on the next dispatch.
    ///
    /// # Errors
    ///
    /// [`BackendError::UnknownOutput`] when the id is not this backend's.
    pub fn remove_output(&mut self, output: OutputId) -> Result<(), BackendError> {
        let Some(index) = self.index(output) else {
            return Err(BackendError::UnknownOutput(output));
        };
        self.outputs.remove(index);
        self.targets.remove(index);
        if let Some(link) = &mut self.link {
            link.forget(output);
        }
        self.pending.retain(|event| {
            !matches!(
                event,
                BackendEvent::OutputResized { output: changed, .. } if *changed == output
            )
        });
        self.pending.push(BackendEvent::OutputDisconnected(output));
        Ok(())
    }

    /// Sets the mode and scale of an output, keeping its supersample factor, and reports the change on the next
    /// dispatch.
    ///
    /// # Errors
    ///
    /// As [`Self::resize_supersampled`].
    pub fn resize(&mut self, output: OutputId, mode: DisplayMode, scale: Scale) -> Result<(), BackendError> {
        let supersample = self
            .outputs
            .iter()
            .find(|entry| entry.id == output)
            .map(|entry| entry.supersample)
            .ok_or(BackendError::UnknownOutput(output))?;
        self.resize_supersampled(output, mode, scale, supersample)
    }

    /// Sets the mode, scale and supersample factor of an output, keeping its orientation, reporting the change on the
    /// next dispatch.
    ///
    /// # Errors
    ///
    /// As [`Self::reconfigure`].
    pub fn resize_supersampled(
        &mut self,
        output: OutputId,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
    ) -> Result<(), BackendError> {
        let orientation = self
            .outputs
            .iter()
            .find(|entry| entry.id == output)
            .map(|entry| entry.orientation)
            .ok_or(BackendError::UnknownOutput(output))?;
        self.reconfigure(output, mode, scale, supersample, orientation)
    }

    /// Sets the mode, scale, supersample factor and orientation of an output, reporting the change on the next
    /// dispatch.
    ///
    /// # Errors
    ///
    /// [`BackendError::UnknownOutput`] when the id is not this backend's,
    /// [`BackendError::DegenerateMode`] when the mode covers no pixels,
    /// [`BackendError::Supersample`] when the factor does not give a whole virtual size within the renderer's limit,
    /// and [`BackendError::Render`] when the new buffer cannot be created. The output keeps what it had in each case.
    pub fn reconfigure(
        &mut self,
        output: OutputId,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
        orientation: Orientation,
    ) -> Result<(), BackendError> {
        let Some(index) = self.index(output) else {
            return Err(BackendError::UnknownOutput(output));
        };
        if mode.width == 0 || mode.height == 0 {
            return Err(BackendError::DegenerateMode {
                width: mode.width,
                height: mode.height,
            });
        }
        let Some(target) = self.targets.get_mut(index) else {
            return Err(BackendError::UnknownOutput(output));
        };
        let limit = target.max_virtual_edge();
        gnoblin_output::supersample::virtual_size(mode, supersample, limit)
            .map_err(|_| BackendError::Supersample(output))?;
        target
            .resize(mode, scale, supersample, orientation)
            .map_err(BackendError::Render)?;
        let Some(entry) = self.outputs.get_mut(index) else {
            return Err(BackendError::UnknownOutput(output));
        };
        entry.mode = mode;
        entry.scale = scale;
        entry.supersample = supersample;
        entry.orientation = orientation;
        // One pending change per output, so the latest size wins and a storm of
        // resizes cannot deliver a queue of sizes that are already gone.
        self.pending.retain(|event| {
            !matches!(
                event,
                BackendEvent::OutputResized { output: changed, .. } if *changed == output
            )
        });
        self.pending.push(BackendEvent::OutputResized {
            output,
            mode,
            scale,
            supersample,
        });
        Ok(())
    }

    /// Queues an input event for the next dispatch.
    pub fn push_input(&mut self, event: InputEvent) {
        self.input.push(event);
    }

    /// The target for an output, for a test that wants its damage or its pixels.
    #[must_use]
    pub fn target_of(&self, output: OutputId) -> Option<&HeadlessTarget> {
        self.index(output).and_then(|index| self.targets.get(index))
    }

    /// The logical size of an output.
    #[must_use]
    pub fn logical_size(&self, output: OutputId) -> Option<Size> {
        self.outputs
            .iter()
            .find(|entry| entry.id == output)
            .map(Output::logical_size)
    }

    /// The pixels of the last frame drawn on an output, read back from its buffer.
    ///
    /// It is an inherent method as well as a [`Backend`] one because a readback does
    /// not depend on the compositor type the backend drives, and a caller should not
    /// have to name one to take a screenshot.
    #[must_use]
    pub fn capture(&mut self, output: OutputId, with_cursor: bool) -> Option<Image> {
        let index = self.index(output)?;
        let target = self.targets.get_mut(index)?;
        target.capture(with_cursor, self.secure_treatment).ok()
    }

    /// Applies the requests a [`HeadlessHandle`] queued, as the next dispatch.
    fn apply_requests(&mut self) {
        let requests = std::mem::take(&mut *self.requests.lock().unwrap_or_else(PoisonError::into_inner));
        for event in requests.input {
            self.input.push(event);
        }
        if let Some(present) = requests.present {
            self.presenting = present;
        }
        if requests.lose_device {
            // Nothing this backend owns survives the device, so the outputs go without per-output events.
            self.outputs.clear();
            self.targets.clear();
            self.pending.clear();
            self.pending.push(BackendEvent::Disconnected);
            return;
        }
        if requests.end_session {
            self.pending.push(BackendEvent::SessionEnded);
        }
        for output in requests.disconnect {
            // A caller that unplugs an output twice is not an error: the second request
            // names nothing and reports nothing.
            let _ = self.remove_output(output);
        }
        for (connector, mode, scale, identity) in requests.connect {
            self.try_push_output(&connector, mode, scale, identity)
                .expect("a virtual output whose renderer this machine can create");
        }
        for (output, mode, scale) in requests.resize {
            match self.resize(output, mode, scale) {
                // Like a second unplug, a resize of an output that is gone names nothing.
                Ok(()) | Err(BackendError::UnknownOutput(_)) => {}
                Err(error) => panic!("a virtual output this machine can resize: {error}"),
            }
        }
    }

    /// Hands everything queued to the host, in order.
    fn deliver_input<S: Host>(&mut self, host: &mut S) {
        while let Some(event) = self.input.next_event() {
            self.observe_device(&event);
            host.input(event);
        }
    }

    /// Takes a device that joins or leaves the session through the input queue into the book of virtual devices,
    /// so the document's `input` section reaches it as it would reach a device of the hardware backend.
    fn observe_device(&mut self, event: &InputEvent) {
        match event {
            InputEvent::DeviceAdded { device } => {
                let news = locked(&self.control).input.add(device, VirtualDevice::default());
                for refused in news {
                    refused.report();
                }
            }
            InputEvent::DeviceRemoved { id } => {
                let _ = locked(&self.control).input.remove(*id);
            }
            _ => {}
        }
    }

    /// Reads what the devkit sent, when the session is shown in one: its input joins the input queue.
    fn pump_link(&mut self) {
        let Self {
            link,
            outputs,
            input,
            pending,
            ..
        } = self;
        let Some(link) = link else {
            return;
        };
        link.pump(outputs, |event| input.push(event));
        // The monitor the devkit's window is on states the output's refresh rate, so a client that paces by the
        // output paces by the screen the picture is shown on.
        for (connector, refresh_mhz) in link.take_refreshes() {
            let Some(entry) = outputs.iter_mut().find(|output| output.connector == connector) else {
                continue;
            };
            if refresh_mhz == 0 || entry.mode.refresh_mhz == refresh_mhz {
                continue;
            }
            log::info!(
                area = "devkit",
                connector = %connector,
                refresh_mhz,
                "the devkit's window is on a monitor with another refresh rate; the output follows it"
            );
            entry.mode.refresh_mhz = refresh_mhz;
            let (output, mode, scale, supersample) = (entry.id, entry.mode, entry.scale, entry.supersample);
            // One pending change per output, the latest.
            pending.retain(|event| {
                !matches!(
                    event,
                    BackendEvent::OutputResized { output: changed, .. } if *changed == output
                )
            });
            pending.push(BackendEvent::OutputResized {
                output,
                mode,
                scale,
                supersample,
            });
        }
    }

    /// The position of an output in the backend's table.
    fn index(&self, output: OutputId) -> Option<usize> {
        self.outputs.iter().position(|entry| entry.id == output)
    }
}

impl<S: Host + 'static> Backend<S> for Headless {
    fn name(&self) -> &'static str {
        "headless"
    }

    fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    fn output(&self, id: OutputId) -> Option<&Output> {
        self.outputs.iter().find(|entry| entry.id == id)
    }

    fn target(&mut self, id: OutputId) -> Option<&mut dyn Target> {
        let index = self.index(id)?;
        self.targets.get_mut(index).map(|target| target as &mut dyn Target)
    }

    fn input(&mut self) -> &mut dyn InputSource {
        &mut self.input
    }

    fn register(&mut self, loop_handle: &LoopHandle<'static, S>) -> io::Result<()> {
        // A headless session is driven by its clients, the synthetic input queue and the requests of its handles, which
        // wake the loop through a ping of their own; the devkit's link, when the session is shown in one, has a
        // descriptor to wait on.
        self.wake.attach(loop_handle)?;
        match &self.link {
            Some(link) => link.register(loop_handle),
            None => Ok(()),
        }
    }

    fn render(&mut self, host: &mut S, output: OutputId) -> Result<Present, BackendError> {
        let index = self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        if !self.presenting {
            // A held present: the host is not asked to describe a frame and the output
            // stays as it was, so nothing reaches it.
            return Ok(Present::Nothing);
        }
        if let Some(target) = self.targets.get_mut(index)
            && target.recovery.is_lost()
        {
            // The device went away under this output: it draws nothing until a renderer is made on a device again.
            // The turn of the rebuild draws nothing either, since the new target holds no pixels: the target asks the
            // host for the whole output (`take_redraw`) and the next turn draws it.
            let now = Instant::now();
            if target.recovery.due(now) {
                match target.rebuild(&mut self.gpu) {
                    Ok(()) => {
                        log::info!(area = "render", output = %output, "the renderer was rebuilt after its device was lost");
                        target.recovery.rebuilt();
                    }
                    Err(error) => {
                        let wait = target.recovery.rebuild_failed(now);
                        log::warn!(area = "render", output = %output, %error, retry_ms = wait.as_millis(), "the renderer could not be rebuilt after its device was lost");
                    }
                }
            }
            return Ok(Present::Nothing);
        }
        self.pump_link();
        if self.link.as_ref().is_some_and(|link| link.awaiting(output)) {
            // The devkit has not shown the output's last frame: nothing is described or drawn, and the host keeps the
            // output's damage until it is asked about it again.
            return Ok(Present::Nothing);
        }
        let started = Instant::now();
        if !host.frame(output, &mut self.frame) {
            // Nothing changed, so nothing is drawn or presented. This is what makes an
            // idle iteration free.
            return Ok(Present::Nothing);
        }
        let composed = started.elapsed();
        let Some(target) = self.targets.get_mut(index) else {
            return Err(BackendError::UnknownOutput(output));
        };
        // A GPU renderer composes an HDR10 output in its working space; captures of it are SDR.
        self.frame.set_hdr(self.outputs.get(index).and_then(|known| known.hdr));
        let drawn = target.draw(&self.frame);
        let painted = started.elapsed();
        // Whatever the draw did, the host reads what the renderer recorded about the frame's shader passes.
        host.drawn(output, &mut self.frame);
        drawn.map_err(BackendError::Render)?;
        let present = target.present(self.frame.damage());
        let result = match &mut self.link {
            // The frame the renderer drew, as a monitor would show it, goes to the devkit.
            Some(link) if link.is_open() => {
                let shown = &self.outputs[index];
                if link.present(shown, &mut target.renderer, target.physical, &target.damage) {
                    Present::Rendered
                } else {
                    present
                }
            }
            _ => present,
        };
        // Where the frame's time went, for whoever measures what a frame costs (`tests/modular/frame_cost.rs`): the host
        // describing it, the renderer drawing it, and the hand-over to the devkit.
        log::debug!(
            area = "render",
            %output,
            compose_us = u64::try_from(composed.as_micros()).unwrap_or(u64::MAX),
            paint_us = u64::try_from((painted - composed).as_micros()).unwrap_or(u64::MAX),
            hand_over_us = u64::try_from((started.elapsed() - painted).as_micros()).unwrap_or(u64::MAX),
            "a frame was composed, painted and handed over"
        );
        Ok(result)
    }

    fn frame_due(&mut self, output: OutputId) -> bool {
        self.pump_link();
        !self.link.as_ref().is_some_and(|link| link.awaiting(output))
    }

    fn reports_presentation(&self) -> bool {
        // A devkit that told the session when the desktop showed a frame is asked for that time for every frame after.
        self.link.as_ref().is_some_and(DevkitLink::reports_presentation)
    }

    fn presentation_depth(&self) -> usize {
        crate::devkit_link::PRESENTATION_DEPTH
    }

    fn capture(&mut self, output: OutputId, with_cursor: bool) -> Option<Image> {
        Self::capture(self, output, with_cursor)
    }

    fn footprint(&self, output: OutputId) -> gnoblin_render_frame::footprint::Footprint {
        self.target_of(output)
            .map(HeadlessTarget::footprint)
            .unwrap_or_default()
    }

    fn renderer_identity(&self, output: OutputId) -> Option<&gnoblin_render_frame::identity::RendererIdentity> {
        self.target_of(output).map(HeadlessTarget::identity)
    }

    fn dispatch(&mut self, host: &mut S) -> Vec<BackendEvent> {
        self.pump_link();
        if let Some(link) = &mut self.link {
            for (output, shown) in link.take_presented() {
                host.presented(output, shown);
            }
        }
        self.deliver_input(host);
        self.apply_requests();
        // What a handle queued this turn is delivered this turn.
        self.deliver_input(host);
        std::mem::take(&mut self.pending)
    }

    fn next_wake(&self) -> Option<std::time::Duration> {
        // A lost renderer is rebuilt when its paced wait is over, and nothing else wakes the loop for that.
        let now = Instant::now();
        self.targets
            .iter()
            .filter_map(|target| target.recovery.retry_in(now))
            .min()
    }

    fn frame_period(&self, output: OutputId) -> Option<std::time::Duration> {
        // A viewer on the devkit link clocks the output: it answers each frame it shows.
        if self.link.as_ref().is_some_and(DevkitLink::is_open) {
            return None;
        }
        let refresh = self.outputs.get(self.index(output)?)?.mode.refresh_mhz;
        // A mode with no rate has no period.
        (refresh > 0).then(|| std::time::Duration::from_nanos(1_000_000_000_000 / u64::from(refresh)))
    }

    fn secure_treatment(&self) -> SecureTreatment {
        self.secure_treatment
    }

    fn set_input_settings(&mut self, input: &gnoblin_config::Input) -> Result<(), crate::InputSettingsRefusal> {
        let news = locked(&self.control).input.set_input(input.clone());
        for refused in news {
            refused.report();
        }
        Ok(())
    }

    fn set_device_overrides(
        &mut self,
        overrides: &[crate::input_settings::DeviceOverride],
    ) -> Result<(), crate::InputSettingsRefusal> {
        let news = locked(&self.control).input.set_overrides(overrides.to_vec());
        for refused in news {
            refused.report();
        }
        Ok(())
    }

    fn capabilities(&mut self) -> Capabilities {
        // The device the first output draws on answers, because a Vulkan device with no depth-stencil format draws no View;
        // before an output exists, what the renderer's kind draws does.
        self.dmabuf
            .capabilities(self.renderer.draws(), self.targets.first_mut())
    }

    fn import_dmabuf(&mut self, dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf) -> Result<(), DmabufImportError> {
        self.import(dmabuf)
    }

    fn buffers_retired(&mut self) -> Retirement {
        self.dmabuf.buffers_retired(self.targets.first_mut())
    }

    fn copy_to_dmabuf(
        &mut self,
        source: DmabufSource<'_>,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
        copy: DmabufCopy,
    ) -> Result<(), DmabufCopyError> {
        self.copy_into_dmabuf(source, dmabuf, copy)
    }

    fn read_dmabuf(&mut self, dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf) -> Result<Image, DmabufCopyError> {
        self.read_from_dmabuf(dmabuf)
    }

    fn read_view(
        &mut self,
        scene: &gnoblin_render_frame::view_scene::ViewScene,
        capture: bool,
        live: &[u64],
    ) -> Result<Image, RenderError> {
        self.targets
            .first_mut()
            .ok_or(RenderError::Unsupported)?
            .read_view(scene, capture, live)
    }

    fn release_views(&mut self) {
        for target in &mut self.targets {
            target.release_views();
        }
    }

    fn release_scratch(&mut self) {
        for target in &mut self.targets {
            target.release_scratch();
        }
    }

    fn output_controls(&self) -> OutputControls {
        OutputControls {
            gamma: true,
            power: true,
            configure: true,
        }
    }

    fn gamma_size(&self, output: OutputId) -> Option<u32> {
        self.index(output).map(|_| HEADLESS_GAMMA_SIZE)
    }

    fn set_gamma(&mut self, output: OutputId, ramp: GammaRamp<'_>) -> Result<(), BackendError> {
        self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        let fits = |table: &[u16]| u32::try_from(table.len()) == Ok(HEADLESS_GAMMA_SIZE);
        if ![ramp.red, ramp.green, ramp.blue].into_iter().all(fits) {
            return Err(BackendError::InvalidGamma(output));
        }
        let tables = [ramp.red.to_vec(), ramp.green.to_vec(), ramp.blue.to_vec()];
        locked(&self.control).gamma.insert(output, tables);
        Ok(())
    }

    fn restore_gamma(&mut self, output: OutputId) -> Result<(), BackendError> {
        self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        locked(&self.control).gamma.remove(&output);
        Ok(())
    }

    fn set_power(&mut self, output: OutputId, on: bool) -> Result<(), BackendError> {
        self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        locked(&self.control).power.insert(output, on);
        Ok(())
    }

    fn set_hdr(&mut self, output: OutputId, sdr_white: Option<u32>) -> Result<(), BackendError> {
        let index = self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        let target = self.targets.get_mut(index).ok_or(BackendError::UnknownOutput(output))?;
        let levels = match sdr_white {
            None => None,
            Some(_) if target.renderer() == RendererKind::Software => {
                return Err(BackendError::Hdr(output, SOFTWARE_HDR));
            }
            Some(sdr_white) => Some(HdrLevels {
                sdr_white,
                min: VIRTUAL_HDR.0,
                peak: VIRTUAL_HDR.1,
            }),
        };
        let entry = self.outputs.get_mut(index).ok_or(BackendError::UnknownOutput(output))?;
        if entry.hdr == levels {
            return Ok(());
        }
        entry.hdr = levels;
        target.repaint = true;
        let (mode, scale, supersample) = (entry.mode, entry.scale, entry.supersample);
        // The host hears the output's new description as a change of the output, as a resize is heard.
        self.pending.retain(|event| {
            !matches!(
                event,
                BackendEvent::OutputResized { output: changed, .. } if *changed == output
            )
        });
        self.pending.push(BackendEvent::OutputResized {
            output,
            mode,
            scale,
            supersample,
        });
        Ok(())
    }

    fn configure_output(
        &mut self,
        output: OutputId,
        mode: DisplayMode,
        scale: Scale,
        supersample: Scale,
        orientation: Orientation,
    ) -> Result<(), BackendError> {
        {
            let mut control = locked(&self.control);
            match control.configure_budget {
                Some(0) => {
                    control.configure_budget = None;
                    return Err(BackendError::Unsupported(output));
                }
                Some(left) => control.configure_budget = Some(left - 1),
                None => {}
            }
        }
        self.reconfigure(output, mode, scale, supersample, orientation)
    }

    fn test_output(
        &mut self,
        output: OutputId,
        mode: DisplayMode,
        _scale: Scale,
        supersample: Scale,
        _orientation: Orientation,
    ) -> Result<(), BackendError> {
        // A virtual output has no kernel to ask: it can be given any mode with pixels and turned any way, which is what
        // `reconfigure` checks before it touches anything.
        let index = self.index(output).ok_or(BackendError::UnknownOutput(output))?;
        if mode.width == 0 || mode.height == 0 {
            return Err(BackendError::DegenerateMode {
                width: mode.width,
                height: mode.height,
            });
        }
        let limit = self
            .targets
            .get_mut(index)
            .ok_or(BackendError::UnknownOutput(output))?
            .max_virtual_edge();
        gnoblin_output::supersample::virtual_size(mode, supersample, limit)
            .map_err(|_| BackendError::Supersample(output))?;
        Ok(())
    }

    fn max_virtual_edge(&mut self, output: OutputId) -> u32 {
        self.index(output).and_then(|index| self.targets.get_mut(index)).map_or(
            gnoblin_output::supersample::MAX_VIRTUAL_EDGE,
            HeadlessTarget::max_virtual_edge,
        )
    }

    fn add_virtual_output(&mut self, mode: DisplayMode, scale: Scale) -> Result<(OutputId, String), BackendError> {
        if mode.width == 0 || mode.height == 0 {
            return Err(BackendError::DegenerateMode {
                width: mode.width,
                height: mode.height,
            });
        }
        // `HEADLESS-<n>` after the default `HEADLESS-1`, numbered from the identity the output gets, skipping a name a
        // caller already gave another output.
        let mut number = self.next_output.saturating_add(1);
        let connector = loop {
            let name = format!("HEADLESS-{number}");
            if !self.outputs.iter().any(|output| output.connector == name) {
                break name;
            }
            number = number.saturating_add(1);
        };
        let id = OutputId::new(self.next_output);
        self.try_push_output(&connector, mode, scale, None)
            .map_err(BackendError::Render)?;
        Ok((id, connector))
    }

    fn remove_virtual_output(&mut self, output: OutputId) -> Result<(), BackendError> {
        self.remove_output(output)
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_types::Point;

    use super::*;
    use crate::DmabufSupport;
    use gnoblin_render_frame::frame::{Layer, Overlay, Solid};
    use gnoblin_types::DeviceId;

    /// A host that describes one red rectangle and records what it was asked.
    #[derive(Default)]
    struct Recorder {
        /// The outputs the host was asked to describe.
        described: Vec<OutputId>,
        inputs: Vec<InputEvent>,
        /// What to describe: a changed frame or nothing at all.
        changed: bool,
        /// The damage the last description held, for the tests to read back.
        damage: Vec<Rect>,
    }

    impl Host for Recorder {
        fn begin_frame(&mut self) {}

        fn frame(&mut self, output: OutputId, frame: &mut OutputFrame) -> bool {
            self.described.push(output);
            self.damage = frame.damage().to_vec();
            if !self.changed {
                return false;
            }
            frame.set_background(gnoblin_types::Color::BLACK);
            frame.push_damage(Rect::new(0, 0, 4, 4));
            frame.push_layer(Layer::Solid(Solid::new(
                Rect::new(0, 0, 4, 4),
                gnoblin_types::Color::from_rgba8(255, 0, 0, 255),
            )));
            true
        }

        fn input(&mut self, event: InputEvent) {
            self.inputs.push(event);
        }
    }

    fn changing() -> Recorder {
        Recorder {
            changed: true,
            ..Recorder::default()
        }
    }

    /// A device loss cannot be caused on demand, so the target is told its draw returned [`RenderError::Lost`], which
    /// is what a renderer on a lost device answers.
    #[test]
    fn a_lost_renderer_is_rebuilt_and_the_whole_output_drawn_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        let mut host = changing();
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&woken);
        let target = &mut backend.targets[0];
        Target::set_redraw_waker(
            target,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        target.recovery.note(&Err::<(), _>(RenderError::Lost));
        assert!(!Target::take_redraw(target), "a lost renderer asks for nothing yet");

        let asked = host.described.len();
        assert_eq!(
            backend.render(&mut host, output),
            Ok(Present::Nothing),
            "the turn of the rebuild draws nothing"
        );
        assert_eq!(
            host.described.len(),
            asked,
            "the host is not asked for a frame the new target could only draw in part"
        );
        let target = &mut backend.targets[0];
        assert!(!target.recovery.is_lost(), "the renderer was rebuilt at once");
        assert_eq!(target.presents(), 1, "nothing was presented on the turn of the rebuild");
        assert_eq!(woken.load(Ordering::SeqCst), 1, "the loop is woken for the redraw");
        assert!(
            Target::take_redraw(target),
            "the rebuilt target asks the host to draw the whole output"
        );
        assert!(!Target::take_redraw(target), "once");

        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        assert_eq!(backend.targets[0].presents(), 2, "the next turn draws and presents");
        let image = backend.capture(output, false).expect("a readback");
        assert_eq!(
            image.colour_at(1, 1),
            Some([255, 0, 0, 255]),
            "the new renderer draws the frame"
        );
    }

    #[test]
    fn rendering_an_unknown_output_is_refused() {
        let mut backend = Headless::new();
        let mut host = changing();
        let error = backend.render(&mut host, OutputId::new(9)).expect_err("unknown output");
        assert_eq!(error, BackendError::UnknownOutput(OutputId::new(9)));
        assert!(
            host.described.is_empty(),
            "the host was asked to describe a gone output"
        );
    }

    #[test]
    fn a_resize_storm_delivers_one_event_with_the_latest_size() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        for step in 1..=100 {
            let mode = DisplayMode::new(640 + step, 480 + step, 60_000);
            backend.resize(output, mode, Scale::integral(1)).expect("mode is valid");
        }
        let mut host = Recorder::default();
        let events = backend.dispatch(&mut host);
        let resizes: Vec<&BackendEvent> = events
            .iter()
            .filter(|event| matches!(event, BackendEvent::OutputResized { .. }))
            .collect();
        assert_eq!(resizes.len(), 1, "one change per output, got {resizes:#?}");
        assert_eq!(
            *resizes[0],
            BackendEvent::OutputResized {
                output,
                mode: DisplayMode::new(740, 580, 60_000),
                scale: Scale::integral(1),
                supersample: Scale::IDENTITY,
            }
        );
        assert_eq!(backend.logical_size(output), Some(Size::new(740, 580)));
    }

    #[test]
    fn a_virtual_output_is_added_with_a_free_connector_and_removed_on_the_next_dispatch() {
        fn driver(backend: &mut Headless) -> &mut dyn Backend<Recorder> {
            backend
        }
        let mut backend = Headless::new();
        let mut host = Recorder::default();
        let _ = backend.dispatch(&mut host);
        let mode = DisplayMode::new(800, 600, 60_000);
        let (added, connector) = driver(&mut backend)
            .add_virtual_output(mode, Scale::integral(2))
            .expect("a virtual output");
        assert_eq!(connector, "HEADLESS-2", "named after the default HEADLESS-1");
        assert_ne!(added, backend.outputs[0].id, "a new identity");
        let events = backend.dispatch(&mut host);
        assert!(
            events.iter().any(|event| matches!(
                event,
                BackendEvent::OutputConnected(output) if output.id == added && output.connector == connector
                    && output.mode == mode && output.scale == Scale::integral(2)
            )),
            "reported like a hotplug: {events:#?}"
        );
        assert_eq!(backend.logical_size(added), Some(Size::new(400, 300)));

        let refused = driver(&mut backend)
            .add_virtual_output(DisplayMode::new(0, 600, 60_000), Scale::integral(1))
            .expect_err("a mode with no pixels");
        assert_eq!(refused, BackendError::DegenerateMode { width: 0, height: 600 });

        driver(&mut backend).remove_virtual_output(added).expect("removed");
        let events = backend.dispatch(&mut host);
        assert!(
            events.contains(&BackendEvent::OutputDisconnected(added)),
            "reported like an unplug: {events:#?}"
        );
        assert_eq!(
            driver(&mut backend).remove_virtual_output(added),
            Err(BackendError::UnknownOutput(added)),
            "an output that is gone is unknown"
        );
    }

    #[test]
    fn a_degenerate_mode_is_refused() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        let error = backend
            .resize(output, DisplayMode::new(0, 480, 60_000), Scale::integral(1))
            .expect_err("a mode with no pixels");
        assert_eq!(error, BackendError::DegenerateMode { width: 0, height: 480 });
        assert_eq!(
            backend.logical_size(output),
            Some(Size::new(1024, 768)),
            "the output kept its mode"
        );
    }

    #[test]
    fn a_test_asks_whether_a_mode_would_be_driven_and_changes_nothing() {
        /// The backend through the trait, as the compositor holds it.
        fn driver(backend: &mut Headless) -> &mut dyn Backend<Recorder> {
            backend
        }
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        assert!(
            driver(&mut backend).output_controls().configure,
            "the virtual output advertises the mode control"
        );
        let wanted = DisplayMode::new(800, 600, 60_000);
        driver(&mut backend)
            .test_output(
                output,
                wanted,
                Scale::integral(2),
                Scale::IDENTITY,
                Orientation::Rotate90,
            )
            .expect("a mode with pixels would be driven, turned or not");
        assert_eq!(
            backend.logical_size(output),
            Some(Size::new(1024, 768)),
            "a test changes nothing"
        );
        assert_eq!(
            driver(&mut backend).test_output(
                output,
                DisplayMode::new(800, 0, 60_000),
                Scale::integral(1),
                Scale::IDENTITY,
                Orientation::Normal
            ),
            Err(BackendError::DegenerateMode { width: 800, height: 0 })
        );
        let stranger = OutputId::new(99);
        assert_eq!(
            driver(&mut backend).test_output(
                stranger,
                wanted,
                Scale::integral(1),
                Scale::IDENTITY,
                Orientation::Normal
            ),
            Err(BackendError::UnknownOutput(stranger))
        );
        assert_eq!(
            driver(&mut backend).output_modes(output),
            vec![DEFAULT_MODE],
            "a virtual output lists the one mode it is in"
        );
        assert!(driver(&mut backend).output_modes(stranger).is_empty());
    }

    #[test]
    fn damage_outside_the_target_is_clipped() {
        let mut target = HeadlessTarget::new(DEFAULT_MODE, Scale::integral(1)).expect("a virtual output");
        let damage = [
            Rect::new(-100, -100, 200, 200),
            Rect::new(1000, 700, 500, 500),
            Rect::new(5000, 5000, 10, 10),
        ];
        assert_eq!(target.present(&damage), Present::Nothing);
        assert_eq!(
            target.damage(),
            &[Rect::new(0, 0, 100, 100), Rect::new(1000, 700, 24, 68)],
            "the damage inside the target is kept and the rest is dropped"
        );
    }

    #[test]
    fn a_backend_with_no_outputs_renders_nothing() {
        let mut backend = Headless::empty();
        assert!(backend.outputs.is_empty());
        let mut host = changing();
        for raw in 0..4 {
            let error = backend
                .render(&mut host, OutputId::new(raw))
                .expect_err("there is no output to draw on");
            assert_eq!(error, BackendError::UnknownOutput(OutputId::new(raw)));
        }
        assert!(
            host.described.is_empty(),
            "the host described an output that does not exist"
        );
        assert!(backend.dispatch(&mut host).is_empty());
    }

    #[test]
    fn queued_input_reaches_the_host_with_no_output_connected() {
        let mut backend = Headless::empty();
        backend.push_input(InputEvent::PointerLeave);
        backend.push_input(InputEvent::Key {
            device: DeviceId::VIRTUAL,
            keycode: 30,
            pressed: true,
        });
        let mut host = Recorder::default();
        assert!(backend.dispatch(&mut host).is_empty(), "no output, so no state change");
        assert_eq!(
            host.inputs,
            vec![
                InputEvent::PointerLeave,
                InputEvent::Key {
                    device: DeviceId::VIRTUAL,
                    keycode: 30,
                    pressed: true,
                },
            ]
        );
    }

    #[test]
    fn a_headless_present_reports_that_it_drew_nothing() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        let mut host = changing();
        assert_eq!(
            backend.render(&mut host, output),
            Ok(Present::Nothing),
            "the headless target presents no pixels to a display"
        );
        assert_eq!(host.described, vec![output]);
        let target = backend.target_of(output).expect("the output has a target");
        assert_eq!(target.presents(), 1, "one present for the one frame that changed");
        assert_eq!(target.size(), Size::new(1024, 768));
        assert_eq!(target.damage(), &[Rect::new(0, 0, 4, 4)]);
        let image = backend.capture(output, false).expect("a readback");
        assert_eq!(
            image.colour_at(1, 1),
            Some([255, 0, 0, 255]),
            "the frame the host described is in the buffer"
        );
    }

    /// A host that describes a secure red square, with an ordinary blue overlay beside it.
    struct SecureScene;

    impl Host for SecureScene {
        fn begin_frame(&mut self) {}

        fn frame(&mut self, _output: OutputId, frame: &mut OutputFrame) -> bool {
            frame.set_background(gnoblin_types::Color::BLACK);
            frame.push_damage(Rect::new(0, 0, 8, 8));
            let mut secret = Solid::new(Rect::new(0, 0, 4, 4), gnoblin_types::Color::from_rgba8(255, 0, 0, 255));
            secret.secure = true;
            frame.push_layer(Layer::Solid(secret));
            let blue = Image::new(Size::new(2, 2), 8, [0, 0, 255, 255].repeat(4)).expect("a 2x2 image");
            let overlay = Overlay::new(Rect::new(4, 4, 2, 2), &blue).expect("an overlay");
            frame.push_layer(Layer::Overlay(overlay));
            true
        }

        fn input(&mut self, _event: InputEvent) {}
    }

    #[test]
    fn a_capture_masks_a_secure_layer_and_keeps_an_ordinary_overlay() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        let mut host = SecureScene;
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        let image = backend.capture(output, false).expect("a readback");
        let [red, green, blue, alpha] = image.colour_at(1, 1).expect("a pixel inside the secure layer");
        assert!(
            red == green && green == blue && alpha == 255 && (100..=155).contains(&red),
            "the secure layer reads as the neutral mask, not red"
        );
        assert_eq!(
            image.colour_at(5, 5),
            Some([0, 0, 255, 255]),
            "an ordinary overlay is in a capture"
        );
    }

    #[test]
    fn a_capture_omits_a_secure_layer_when_the_session_says_so() {
        let mut backend = Headless::with_config(HeadlessConfig {
            secure_treatment: SecureTreatment::Omit,
            ..HeadlessConfig::new()
        })
        .expect("a software headless session");
        let output = backend.outputs[0].id;
        let mut host = SecureScene;
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        let image = backend.capture(output, false).expect("a readback");
        assert_eq!(
            image.colour_at(1, 1),
            Some([0, 0, 0, 255]),
            "the omitted layer leaves the black background showing"
        );
        assert_eq!(
            image.colour_at(5, 5),
            Some([0, 0, 255, 255]),
            "an ordinary overlay is in a capture"
        );
    }

    /// Secure content is replaced before any resampling: the displayed frame of a
    /// supersampled output is the average of a frame that already holds the mask, so no averaged pixel can carry a trace
    /// of the layer's own pixels. A red secure square is the probe: any pixel with a channel that differs from the
    /// neutral grey the mask is would be red leaking through the average. The factor 3/2 is the case a box average
    /// cannot hide behind: the square's edge falls inside a displayed pixel.
    #[test]
    fn a_supersampled_capture_masks_a_secure_layer_before_it_averages() {
        for factor in [gnoblin_types::Scale::integral(2), gnoblin_types::Scale::new(3, 2)] {
            let mut backend = Headless::new();
            let output = backend.outputs[0].id;
            let (mode, scale) = (backend.outputs[0].mode, backend.outputs[0].scale);
            backend
                .resize_supersampled(output, mode, scale, factor)
                .expect("the factor gives a whole virtual size");
            let mut host = SecureScene;
            assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
            let hires = backend.capture(output, false).expect("a hi-res readback");
            let shown =
                Backend::<SecureScene>::capture_display(&mut backend, output, false).expect("the displayed frame");
            assert_eq!(shown.size(), Size::new(mode.width, mode.height));
            assert!(
                hires.size().width > shown.size().width,
                "the frame is composed at the factor"
            );
            for (name, image) in [("composed", &hires), ("displayed", &shown)] {
                for y in 0..3 {
                    for x in 0..3 {
                        let [red, green, blue, alpha] = image.colour_at(x, y).expect("a pixel inside the secure layer");
                        assert!(
                            red == green && green == blue && alpha == 255,
                            "the {name} frame at {x},{y} (factor {factor:?}) is {red},{green},{blue},{alpha}, not the neutral mask"
                        );
                    }
                }
            }
        }
    }

    #[cfg(feature = "gles")]
    #[test]
    fn a_headless_session_can_draw_with_the_gles_renderer() {
        // The renderer is a configuration choice, and the two paths must be
        // interchangeable: the same host frame, the same probe, the same pixel.
        let Ok(mut backend) = Headless::with_config(HeadlessConfig::gles()) else {
            println!("skipping the GLES headless test: no surfaceless EGL context on this machine");
            return;
        };
        assert_eq!(
            RendererKind::default(),
            RendererKind::Software,
            "the default stays software"
        );
        let output = backend.outputs[0].id;
        let mut host = changing();
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        let image = backend.capture(output, false).expect("a readback");
        assert_eq!(
            image.colour_at(1, 1),
            Some([255, 0, 0, 255]),
            "the GLES path draws the same frame the software path does"
        );
        let target = backend.target_of(output).expect("the output has a target");
        assert_eq!(target.renderer(), RendererKind::Gles);
        assert_eq!(
            target.presents(),
            1,
            "a headless target reports no present, whichever renderer drew"
        );
    }

    /// The lock releases every View texture: a readback made one, and giving the views back leaves the renderer
    /// holding none, so a View read afterwards is drawn again from the scene it has then.
    #[cfg(feature = "gles")]
    #[test]
    fn releasing_the_views_gives_back_every_texture_a_readback_made() {
        use gnoblin_render_frame::view_scene::ViewScene;
        let Ok(mut backend) = Headless::with_config(HeadlessConfig::gles()) else {
            println!("skipping the GLES headless test: no surfaceless EGL context on this machine");
            return;
        };
        let scene = ViewScene::new(1, 1, Size::new(8, 8), Vec::new(), None);
        let target = backend.targets.first_mut().expect("a target");
        target.read_view(&scene, true, &[1]).expect("a blank scene reads");
        let held =
            |target: &mut HeadlessTarget| target.renderer.gles_mut().expect("a GLES renderer").subtree_textures();
        assert_eq!(held(target), 1, "the readback made a texture");
        target.release_views();
        assert_eq!(held(target), 0, "releasing the views gave it back");
        target.read_view(&scene, true, &[1]).expect("drawn again");
        assert_eq!(held(target), 1, "and a later read draws the View again");
    }

    #[test]
    fn a_renderer_setting_reaches_the_headless_configuration() {
        assert_eq!(
            HeadlessConfig::from_setting(RendererChoice::Auto),
            HeadlessConfig::new(),
            "auto is what a session that says nothing gets"
        );
        assert_eq!(
            HeadlessConfig::from_setting(RendererChoice::Gles),
            HeadlessConfig::gles()
        );
        assert_eq!(
            HeadlessConfig::from_setting(RendererChoice::Vulkan),
            HeadlessConfig::vulkan()
        );
    }

    #[cfg(not(feature = "gles"))]
    #[test]
    fn a_build_without_the_gles_feature_cannot_make_a_gles_headless_session() {
        assert!(Headless::with_config(HeadlessConfig::gles()).is_err());
    }

    #[cfg(feature = "vulkan")]
    #[test]
    fn a_headless_session_can_draw_with_the_vulkan_renderer() {
        let Ok(mut backend) = Headless::with_config(HeadlessConfig::vulkan()) else {
            println!("skipping the Vulkan headless test: no Vulkan loader or device on this machine");
            return;
        };
        let output = backend.outputs[0].id;
        let mut host = changing();
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        let image = backend.capture(output, false).expect("a readback");
        assert_eq!(
            image.colour_at(1, 1),
            Some([255, 0, 0, 255]),
            "the Vulkan path draws the same frame the software path does"
        );
        let target = backend.target_of(output).expect("the output has a target");
        assert_eq!(target.renderer(), RendererKind::Vulkan);
    }

    /// A software output stays SDR and says why; a GPU output is driven in HDR10 at the virtual levels with the white it is
    /// given, the host hears it as a change of the output, and SDR is accepted from either.
    #[test]
    fn hdr_is_refused_in_software_and_set_on_a_gpu_output() {
        let mut software = Headless::new();
        let id = software.outputs[0].id;
        let refused = Backend::<Recorder>::set_hdr(&mut software, id, Some(203)).expect_err("software composes in SDR");
        assert_eq!(refused, BackendError::Hdr(id, SOFTWARE_HDR));
        assert!(refused.to_string().contains("drawn in software"), "{refused}");
        Backend::<Recorder>::set_hdr(&mut software, id, None).expect("SDR is what it draws");
        assert_eq!(software.outputs[0].hdr, None);
        let Ok(mut gpu) = Headless::with_config(HeadlessConfig::gles()) else {
            println!("skipping the GPU half: no GLES context on this machine");
            return;
        };
        let id = gpu.outputs[0].id;
        let mut host = changing();
        Backend::<Recorder>::dispatch(&mut gpu, &mut host);
        Backend::<Recorder>::set_hdr(&mut gpu, id, Some(250)).expect("a GPU output takes HDR10");
        assert_eq!(
            gpu.outputs[0].hdr,
            Some(HdrLevels {
                sdr_white: 250,
                min: VIRTUAL_HDR.0,
                peak: VIRTUAL_HDR.1,
            })
        );
        let events = Backend::<Recorder>::dispatch(&mut gpu, &mut host);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, BackendEvent::OutputResized { output, .. } if *output == id)),
            "the host hears the change: {events:?}"
        );
        // A headless output scans nothing out, so its present is `Nothing`; the frame is drawn into its target, and a
        // capture of the HDR output is the SDR picture of the recorder's red square.
        let presents = gpu.targets[0].presents();
        assert_eq!(
            Backend::<Recorder>::render(&mut gpu, &mut host, id),
            Ok(Present::Nothing),
            "an HDR frame is drawn"
        );
        assert_eq!(gpu.targets[0].presents(), presents + 1, "the frame reached the target");
        let picture = gpu.capture(id, false).expect("a capture of the HDR output");
        assert_eq!(picture.colour_at(1, 1), Some([255, 0, 0, 255]));
        Backend::<Recorder>::set_hdr(&mut gpu, id, None).expect("back to SDR");
        assert_eq!(gpu.outputs[0].hdr, None);
    }

    /// The software renderer cannot render into a client's buffer, so a session that draws with it offers no GPU capture
    /// and the capture protocols serve shared memory only. The Vulkan renderer writes a capture into a linear buffer in its
    /// packed formats (`gnoblin_render_vulkan::linear_formats`), and so a session that draws with it offers exactly those,
    /// and no more than linear, though a device that imports dmabufs as images takes more from clients to draw.
    #[test]
    fn a_software_session_offers_no_gpu_capture_and_a_vulkan_one_offers_its_linear_formats() {
        let mut software = Headless::new();
        let answered = Backend::<Recorder>::capabilities(&mut software);
        assert!(answered.capture.is_none());
        assert!(answered.pictures.is_none());
        assert_eq!(
            answered.draws,
            RendererKind::Software.draws(),
            "the software renderer answers what its code draws"
        );
        #[cfg(feature = "vulkan")]
        {
            let Ok(mut vulkan) = Headless::with_config(HeadlessConfig::vulkan()) else {
                println!("skipping the Vulkan half: no Vulkan loader or device on this machine");
                return;
            };
            let answered = Backend::<Recorder>::capabilities(&mut vulkan);
            let capture = answered
                .capture
                .expect("the Vulkan renderer writes a capture into a linear buffer");
            let picture = answered.pictures.expect("and writes a picture the CPU holds into one");
            let offered: Vec<_> = gnoblin_render_vulkan::linear_formats();
            assert!(!offered.is_empty());
            for support in [&capture, &picture] {
                assert_eq!(
                    support.formats.iter().count(),
                    offered.len(),
                    "exactly what the renderer offers"
                );
                assert!(
                    offered.iter().all(|format| support.offers(*format)),
                    "every format the renderer offers is offered to the capture client"
                );
            }
            assert!(
                answered.draws.views,
                "a Vulkan device with a depth-stencil format draws a View on the GPU"
            );
        }
    }

    /// The outputs of one backend draw on one Vulkan device: a window that spans two outputs is uploaded once, and a lost
    /// device is lost once. An output built with its own share would make a device of its own.
    #[cfg(feature = "vulkan")]
    #[test]
    fn the_outputs_of_a_headless_backend_share_one_vulkan_device() {
        let Ok(mut backend) = Headless::with_config(HeadlessConfig::vulkan()) else {
            println!("skipping: no Vulkan loader or device on this machine");
            return;
        };
        backend
            .try_push_output("HEADLESS-2", DEFAULT_MODE, Scale::integral(1), None)
            .expect("a second output");
        let [first, second] = &mut backend.targets[..] else {
            panic!("two outputs");
        };
        let device = |target: &mut HeadlessTarget| {
            std::rc::Rc::clone(target.renderer.vulkan_mut().expect("a Vulkan renderer").gpu())
        };
        assert!(
            std::rc::Rc::ptr_eq(&device(first), &device(second)),
            "both outputs draw on the device the first one made"
        );
        let separate =
            HeadlessTarget::with_renderer(RendererKind::Vulkan, DEFAULT_MODE, Scale::integral(1), Scale::IDENTITY)
                .expect("a target on its own share");
        let mut separate = separate;
        assert!(
            !std::rc::Rc::ptr_eq(&device(first), &device(&mut separate)),
            "a target built with no share makes a device of its own"
        );
    }

    /// The Vulkan renderer draws at any compositing scale into an image of any size the device allows, so a supersampled
    /// output needs nothing special of it: the hi-res capture is the virtual size, the displayed frame is its box
    /// average, and the device's image limit is what `max_virtual_edge` reports (a factor past it is refused naming the
    /// output before the image is created).
    #[cfg(feature = "vulkan")]
    #[test]
    fn a_vulkan_headless_output_can_be_supersampled() {
        let Ok(mut backend) = Headless::with_config(HeadlessConfig::vulkan()) else {
            println!("skipping the Vulkan supersample test: no Vulkan loader or device on this machine");
            return;
        };
        let output = backend.outputs[0].id;
        let mode = backend.outputs[0].mode;
        let scale = backend.outputs[0].scale;
        let limit = Backend::<Recorder>::max_virtual_edge(&mut backend, output);
        assert!(limit >= 1024, "the device reports an image limit: {limit}");
        backend
            .resize_supersampled(output, mode, scale, Scale::integral(2))
            .expect("a factor of two is within the device's image limit");
        let mut host = changing();
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        let hires = backend.capture(output, false).expect("a hi-res readback");
        assert_eq!(hires.size(), Size::new(mode.width * 2, mode.height * 2));
        assert_eq!(
            hires.colour_at(1, 1),
            Some([255, 0, 0, 255]),
            "the frame is drawn at the factor"
        );
        let shown = Backend::<Recorder>::capture_display(&mut backend, output, false).expect("the displayed frame");
        assert_eq!(shown.size(), Size::new(mode.width, mode.height));
        assert_eq!(shown.data(), hires.downsample(shown.size()).data());
        assert_eq!(
            backend.resize_supersampled(output, mode, scale, Scale::integral(1_000_000)),
            Err(BackendError::Supersample(output)),
            "a factor past the limit is refused and the output keeps its size"
        );
    }

    #[test]
    fn a_backend_that_changed_nothing_draws_nothing() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        let mut host = Recorder::default();
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        let target = backend.target_of(output).expect("the output has a target");
        assert_eq!(target.presents(), 0, "an idle iteration does not present");
        assert!(target.damage().is_empty());
        let image = backend.capture(output, false).expect("a readback");
        assert_eq!(
            image.colour_at(0, 0),
            Some([0, 0, 0, 0]),
            "nothing was drawn, so the buffer holds no pixels"
        );
    }

    #[test]
    fn a_screenshot_of_an_unknown_output_is_none() {
        let mut backend = Headless::new();
        assert!(backend.capture(OutputId::new(4), false).is_none());
    }

    #[test]
    fn a_started_backend_reports_its_output_once() {
        let mut backend = Headless::new();
        let mut host = Recorder::default();
        let events = backend.dispatch(&mut host);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], BackendEvent::OutputConnected(_)));
        assert!(backend.dispatch(&mut host).is_empty(), "a change is reported once");
    }

    #[test]
    fn a_hotplug_from_a_handle_is_reported_once() {
        let mut backend = Headless::new();
        let mut host = changing();
        let started = backend.dispatch(&mut host);
        assert_eq!(started.len(), 1, "the start-up output: {started:#?}");
        let handle = backend.handle();
        handle
            .connect_output("HEADLESS-2", DisplayMode::new(800, 600, 60_000), Scale::integral(1))
            .expect("a mode with pixels");
        let events = backend.dispatch(&mut host);
        assert_eq!(events.len(), 1, "one output connected: {events:#?}");
        assert_eq!(
            backend.outputs.len(),
            2,
            "the backend drives the output it was asked for"
        );
        assert!(backend.dispatch(&mut host).is_empty(), "a hotplug is reported once");
    }

    #[test]
    fn a_hotplug_after_an_unplug_does_not_reuse_an_identity() {
        let mut backend = Headless::new();
        let first = backend.outputs[0].id;
        let handle = backend.handle();
        handle.disconnect_output(first);
        handle
            .connect_output("HEADLESS-2", DisplayMode::new(800, 600, 60_000), Scale::integral(1))
            .expect("a mode with pixels");
        let mut host = changing();
        backend.dispatch(&mut host);
        let connected: Vec<OutputId> = backend.outputs.iter().map(|output| output.id).collect();
        assert_eq!(connected.len(), 1);
        assert_ne!(
            connected[0], first,
            "an identity names one output for the life of the backend"
        );
        assert!(
            backend.target_of(first).is_none(),
            "the unplugged output left no target behind"
        );
    }

    #[test]
    fn a_held_present_keeps_the_output_as_it_was() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        let presents = backend.target_of(output).map(HeadlessTarget::presents);
        backend.handle().hold_presents(true);
        let mut host = changing();
        backend.dispatch(&mut host);
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        assert!(host.described.is_empty(), "a held frame is not described");
        assert_eq!(
            backend.target_of(output).map(HeadlessTarget::presents),
            presents,
            "a held frame is not presented"
        );

        backend.handle().hold_presents(false);
        backend.dispatch(&mut host);
        assert_eq!(backend.render(&mut host, output), Ok(Present::Nothing));
        assert_eq!(host.described, vec![output], "a resumed present reaches the host");
    }

    #[test]
    fn a_pointer_position_converts_to_the_outputs_logical_space() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        backend.push_input(InputEvent::PointerMotion {
            device: DeviceId::VIRTUAL,
            output,
            position: Point::new(10, 20),
        });
        let mut host = Recorder::default();
        backend.dispatch(&mut host);
        assert_eq!(
            host.inputs,
            vec![InputEvent::PointerMotion {
                device: DeviceId::VIRTUAL,
                output,
                position: Point::new(10, 20),
            }]
        );
    }

    #[test]
    fn a_resize_replaces_the_pixels() {
        let mut backend = Headless::new();
        let output = backend.outputs[0].id;
        let mut host = changing();
        backend.render(&mut host, output).expect("the first frame");
        backend
            .resize(output, DisplayMode::new(64, 48, 60_000), Scale::integral(1))
            .expect("a new mode");
        let target = backend.target_of(output).expect("the output has a target");
        assert_eq!(target.physical_size(), Size::new(64, 48));
        assert_eq!(target.size(), Size::new(64, 48));
        backend.render(&mut host, output).expect("the frame after the resize");
        let image = backend.capture(output, false).expect("a readback");
        assert_eq!(
            image.size(),
            Size::new(64, 48),
            "the readback follows the new buffer, not the old one"
        );
    }

    /// A `Dmabuf` of `size` in `format`, with `planes` planes of `/dev/null`: the shape of a GPU buffer.
    fn fake_dmabuf(
        format: smithay::backend::allocator::Fourcc,
        modifier: smithay::backend::allocator::Modifier,
        planes: u32,
    ) -> smithay::backend::allocator::dmabuf::Dmabuf {
        use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
        let mut builder = Dmabuf::builder((16, 16), format, modifier, DmabufFlags::empty());
        for _ in 0..planes {
            let fd = std::os::fd::OwnedFd::from(std::fs::File::open("/dev/null").expect("/dev/null opens"));
            assert!(builder.add_plane(fd, 0, 64));
        }
        builder.build().expect("a dmabuf with a plane")
    }

    /// An importer that accepts everything and remembers how many buffers it saw.
    struct Counting(Arc<Mutex<u32>>);

    impl DmabufProvider for Counting {
        fn support(&mut self) -> Option<DmabufSupport> {
            use smithay::backend::allocator::{Format, Fourcc, Modifier};
            Some(DmabufSupport::new(
                None,
                [Format {
                    code: Fourcc::Argb8888,
                    modifier: Modifier::Linear,
                }],
            ))
        }

        fn import(&mut self, _dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf) -> Result<(), DmabufImportError> {
            *self.0.lock().expect("the counter") += 1;
            Ok(())
        }
    }

    #[test]
    fn the_software_renderer_offers_no_dmabuf() {
        use smithay::backend::allocator::{Fourcc, Modifier};
        let mut backend = Headless::new();
        assert!(
            Backend::<Recorder>::capabilities(&mut backend).dmabuf.is_none(),
            "pixman reads CPU memory: it cannot draw a GPU buffer, so nothing is offered"
        );
        assert_eq!(
            backend.import(&fake_dmabuf(Fourcc::Argb8888, Modifier::Linear, 1)),
            Err(DmabufImportError::Unsupported),
            "and nothing is imported"
        );
        let empty = Backend::<Recorder>::capabilities(&mut Headless::empty());
        assert!(
            empty.dmabuf.is_none(),
            "a session with no output has no renderer to ask"
        );
        assert_eq!(
            empty.draws,
            RendererKind::Software.draws(),
            "and draws what its renderer's kind draws until it has one"
        );
    }

    #[test]
    fn an_import_checks_the_offer_and_the_planes_before_the_importer() {
        use smithay::backend::allocator::{Fourcc, Modifier};
        let seen = Arc::new(Mutex::new(0));
        let mut backend = Headless::new().with_dmabuf_provider(Box::new(Counting(Arc::clone(&seen))));
        assert!(
            Backend::<Recorder>::capabilities(&mut backend).dmabuf.is_some(),
            "the provider's answer replaces the renderer's"
        );

        assert_eq!(
            backend.import(&fake_dmabuf(Fourcc::Argb8888, Modifier::Linear, 1)),
            Ok(()),
            "an offered pair of one plane is imported"
        );
        assert_eq!(
            backend.import(&fake_dmabuf(Fourcc::Argb8888, Modifier::Invalid, 1)),
            Err(DmabufImportError::NotOffered),
            "the same code with another modifier is a different pair"
        );
        assert_eq!(
            backend.import(&fake_dmabuf(Fourcc::Abgr8888, Modifier::Linear, 1)),
            Err(DmabufImportError::NotOffered),
            "a format that was never offered"
        );
        assert_eq!(
            backend.import(&fake_dmabuf(Fourcc::Argb8888, Modifier::Linear, 2)),
            Err(DmabufImportError::BadPlanes),
            "a linear buffer cannot have a second plane"
        );
        assert_eq!(
            *seen.lock().expect("the counter"),
            1,
            "only the first reached the importer"
        );
    }

    #[cfg(feature = "gles")]
    #[test]
    fn a_gles_session_offers_what_its_display_imports() {
        let Ok(mut backend) = Headless::with_config(HeadlessConfig::gles()) else {
            println!("skipping: no surfaceless EGL context on this machine");
            return;
        };
        // A GLES display offers the protocol only when it names a render node a client can allocate on: Mesa's llvmpipe
        // on a surfaceless display imports formats but has no device, so its offer is withheld (`client_dmabuf_support`).
        let (formats, node) = backend
            .targets
            .first_mut()
            .and_then(HeadlessTarget::gles)
            .map(|gles| (gles.dmabuf_formats(), gles.render_node()))
            .expect("a GLES target");
        let offered = Backend::<Recorder>::capabilities(&mut backend).dmabuf;
        println!(
            "the GLES display imports {} dmabuf pair(s) on render node {node:?}",
            formats.len()
        );
        assert_eq!(
            offered.is_some(),
            !formats.is_empty() && node.is_some(),
            "the session serves dmabuf exactly when its display imports a format and names a render node"
        );
    }
}
