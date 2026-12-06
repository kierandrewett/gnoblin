#![allow(unsafe_code)]
//! The Vulkan instance, the device the renderer draws on, the validation layer, and the one queue and timeline every frame
//! of every output on the device is submitted to.
//!
//! This file and its siblings `memory.rs`, `pipeline.rs`, `sync.rs`, `textures.rs` and `frame.rs` are the `unsafe` shim of
//! the Vulkan renderer: `ash` is a raw binding, so every call into the loader or a driver is
//! `unsafe`. The rules the blocks rely on are the same everywhere:
//!
//! - a handle is created from a live [`VkContext`] and destroyed by the `Drop` of the
//!   wrapper that owns it, while that wrapper still holds an `Rc` to the context, so the
//!   device outlives everything made on it;
//! - the renderer drives one queue from one thread. A frame signals the next value of the context's timeline semaphore, and
//!   nothing a frame used is touched or destroyed until the timeline has reached its value ([`VkContext::wait`], or the
//!   retire queue of `sync.rs`);
//! - a structure handed to the driver borrows only data that outlives the call.
//!
//! # Device choice
//!
//! Every physical device the loader lists is looked at. A device is acceptable when it speaks Vulkan 1.2 with timeline
//! semaphores, has a graphics queue and supports the two formats the renderer uses (an `R8G8B8A8_UNORM` target
//! it can blend into and copy from, and a `B8G8R8A8_UNORM` texture it can sample and copy
//! into). Among those, a discrete GPU is preferred over an integrated one, then a virtual
//! one, then a CPU implementation such as lavapipe, which is accepted rather than refused:
//! it is what a machine with no GPU, and the tests, have.
//!
//! # Validation
//!
//! `VK_LAYER_KHRONOS_validation` is enabled in debug builds when it is installed
//! ([`Validation::Auto`]), and a debug messenger collects what it reports so a test can
//! fail on it. Errors of any type and validation warnings are collected; the rest is noise.
//! [`Validation::Synchronized`] adds the layer's synchronisation checks, which is where races between frames in flight
//! show. A release build, or a machine without the layer, runs without it.
//!
//! Older layers (1.3.239, Debian 12, is one) are not safe for two threads that each have a validated device. Every call finds
//! its per-device data in one global map that is changed, without a lock, when an instance or a device is made or destroyed
//! (Khronos issue 4391, `GetLayerDataPtr` is a data race; fixed in 2026 with a shared mutex), so a thread that makes or drops
//! a renderer while another thread calls into the layer takes that thread down with a null read inside the layer. A
//! validated context therefore holds the process's validation seat for its whole life ([`ValidationSeat`]): a renderer on
//! another thread that wants validation waits for it, and a second one on the same thread shares it.

#[cfg(test)]
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::ThreadId;
use std::time::Duration;

use ash::ext::{debug_utils, validation_features};
use ash::{Device, Entry, Instance, vk};

use gnoblin_render_frame::identity::RendererIdentity;

use super::error::VulkanError;
use super::memory::{Memory, RenderCounters};
use super::pipeline::PipelineCacheLocation;
use super::sync::Timeline;

use crate::log;

/// The validation layer the renderer asks for in debug builds.
const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// The device extensions dmabuf import, export and fences use (design 8.2), which the context enables when the device has them.
///
/// None is required: the linear path of `dmabuf.rs` maps a buffer and needs no extension, which is what a device without
/// `VK_EXT_image_drm_format_modifier` (lavapipe) does. A device that has them can import tiled buffers as images and hand a
/// frame's fence out as a `sync_file`; `Vulkan::dmabuf_extensions` says which it has.
pub(super) const DMABUF_EXTENSIONS: [&CStr; 6] = [
    c"VK_KHR_external_memory_fd",
    c"VK_EXT_external_memory_dma_buf",
    c"VK_EXT_image_drm_format_modifier",
    c"VK_KHR_external_semaphore_fd",
    c"VK_EXT_queue_family_foreign",
    c"VK_EXT_physical_device_drm",
];

/// The format of the target a frame is drawn into and read back from.
///
/// Its bytes are red, green, blue, alpha in memory, which is the order [`Image`](gnoblin_render_frame::image::Image) promises.
pub(super) const TARGET_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// The format of a client's `argb8888` or `xrgb8888` buffer on a little-endian machine.
pub(super) const SHM_FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;

/// How long a wait for the GPU may take before the device is treated as lost.
pub(super) const WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// How the renderer finds the Vulkan loader.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Loader {
    /// The system's loader, `libvulkan.so.1`.
    #[default]
    System,
    /// A loader at this path. It is how a test provokes [`VulkanError::NoLoader`].
    Library(PathBuf),
}

/// Which physical device the renderer uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DeviceChoice {
    /// The best acceptable device, ranked as the module documentation says.
    #[default]
    Best,
    /// The first acceptable device whose name contains this text, case-insensitively.
    Named(String),
    /// The device on the DRM node with this `dev_t`, primary or render: the one a host compositor's dmabuf `main_device` or a
    /// KMS card names. Without a device on that node the choice is [`VulkanError::NoDevice`], and the caller may ask for
    /// [`DeviceChoice::Best`].
    RenderNode(u64),
}

/// Whether the validation layer is enabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Validation {
    /// On in debug builds when the layer is installed, off otherwise.
    #[default]
    Auto,
    /// As [`Validation::Auto`], and with the layer's synchronisation validation, which checks every barrier of a frame
    /// against the frames in flight beside it. The tests ask for it. It costs a good deal of CPU time, so a session does
    /// not.
    Synchronized,
    /// Never.
    Off,
}

/// How a renderer is created.
///
/// The default is what the compositor uses. The other values exist for the things a
/// test has to provoke on purpose: a machine with no loader, a machine with no
/// acceptable device, and a cache file that is not there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VulkanOptions {
    /// Where the loader comes from.
    pub loader: Loader,
    /// Which device to use.
    pub device: DeviceChoice,
    /// Whether to enable the validation layer.
    pub validation: Validation,
    /// Where the driver's pipeline cache is kept between runs.
    pub pipeline_cache: PipelineCacheLocation,
}

/// What kind of device the renderer is drawing on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuKind {
    /// A discrete GPU.
    Discrete,
    /// An integrated GPU.
    Integrated,
    /// A virtual GPU.
    Virtual,
    /// A CPU implementation, such as lavapipe.
    Cpu,
    /// Anything else the driver reports.
    Other,
}

impl GpuKind {
    fn from_vulkan(kind: vk::PhysicalDeviceType) -> Self {
        match kind {
            vk::PhysicalDeviceType::DISCRETE_GPU => Self::Discrete,
            vk::PhysicalDeviceType::INTEGRATED_GPU => Self::Integrated,
            vk::PhysicalDeviceType::VIRTUAL_GPU => Self::Virtual,
            vk::PhysicalDeviceType::CPU => Self::Cpu,
            _ => Self::Other,
        }
    }

    /// Higher is preferred.
    fn rank(self) -> u8 {
        match self {
            Self::Discrete => 4,
            Self::Integrated => 3,
            Self::Virtual => 2,
            Self::Cpu => 1,
            Self::Other => 0,
        }
    }
}

/// The device a renderer chose, for a log line and a startup report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The driver's name for the device.
    pub name: String,
    /// What kind of device it is.
    pub kind: GpuKind,
    /// What the driver says draws on it: the API version, the device and the driver's names.
    pub identity: RendererIdentity,
}

/// Failures a test injects into the driver calls the renderer makes.
///
/// A real out-of-memory or a lost device cannot be provoked on a software driver, so the
/// calls where it matters consult these cells. They exist only in test builds.
#[cfg(test)]
#[derive(Default)]
pub(super) struct Faults {
    /// Fail the next texture allocation after this many succeed.
    pub texture_allocation: Cell<Option<(u32, vk::Result)>>,
    /// Fail the next queue submission without submitting.
    pub submit: Cell<Option<vk::Result>>,
    /// Fail the next creation of a plugin's shader pipeline, after its source compiled.
    pub pipeline: Cell<Option<vk::Result>>,
    /// Make the next shader build wait this long on its worker before it starts, as a slow driver would.
    pub build_delay: Cell<Option<std::time::Duration>>,
    /// Make the next submission wait for a timeline semaphore the test holds to reach a value, as a slow GPU would: the
    /// frame is submitted and does not run until the test signals it.
    pub gate: Cell<Option<(vk::Semaphore, u64)>>,
}

/// The loader, instance and logical device, with the memory properties and limits the
/// renderer reads, the allocator, and the timeline every submission signals.
pub(super) struct VkContext {
    // Kept alive because the instance's function pointers live in the loaded library.
    _entry: Entry,
    instance: Instance,
    messenger: Option<Messenger>,
    pub(super) device: Device,
    pub(super) queue: vk::Queue,
    pub(super) family: u32,
    pub(super) limits: vk::PhysicalDeviceLimits,
    /// How many bits of a timestamp the queue writes: 0 when it writes none.
    pub(super) timestamp_bits: u32,
    pub(super) info: DeviceInfo,
    /// What identifies the device's pipeline cache: vendor, device and the driver's UUID.
    pub(super) cache_identity: CacheIdentity,
    /// What the validation layer reported, see [`Validation`].
    pub(super) messages: Arc<Mutex<Vec<String>>>,
    /// Whether the validation layer is on.
    pub(super) validating: bool,
    /// The allocator every buffer and image is made from, and the counters it keeps.
    pub(super) memory: Memory,
    /// Counts the frames submitted and says which have finished.
    pub(super) timeline: Timeline,
    /// The dmabuf extensions the device has and the context enabled (`DMABUF_EXTENSIONS`).
    pub(super) extensions: Vec<&'static CStr>,
    /// The depth-stencil format a View's picture and a 3D layer's depth test use: `D24S8` where the device draws into it,
    /// else `D32S8`, and `None` on a device with neither (which then draws no View and no 3D layer).
    pub(super) depth_format: Option<vk::Format>,
    /// The `dev_t` of the render node of the device, when the driver names one (`VK_EXT_physical_device_drm`, or the
    /// PCI address of `VK_EXT_pci_bus_info` looked up in sysfs): what a client is told to allocate on, and what a host's
    /// dmabuf `main_device` is matched with.
    pub(super) render_node: Option<u64>,
    /// The physical device the context was made on, for the format queries of dmabuf import (`import.rs`).
    pub(super) physical: vk::PhysicalDevice,
    #[cfg(test)]
    pub(super) faults: Faults,
    /// The validation seat this context holds while the layer is on, released after everything above is gone: the last
    /// field, so it is dropped last.
    _seat: Option<ValidationSeat>,
}

/// What a pipeline cache blob is for: it is refused by any other device or driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CacheIdentity {
    pub vendor: u32,
    pub device: u32,
    pub uuid: [u8; vk::UUID_SIZE],
}

/// The debug messenger and the sink it writes into.
struct Messenger {
    loader: debug_utils::Instance,
    handle: vk::DebugUtilsMessengerEXT,
    /// An `Arc::into_raw` of the sink, released when the messenger is destroyed.
    sink: *const Mutex<Vec<String>>,
}

/// Which thread's contexts use the validation layer right now, and how many.
static SEAT: Mutex<Option<(ThreadId, usize)>> = Mutex::new(None);

/// Signalled when the seat is let go.
static SEAT_FREE: Condvar = Condvar::new();

/// The process-wide right to have contexts that use the validation layer, held by one thread at a time.
///
/// The layer's global map of per-device data is not safe against a thread that makes or destroys an instance or a device
/// while another thread calls into the layer (see the module docs, "Validation"). The renderer's own test binary makes one
/// renderer per test thread and took the process down with a segmentation fault inside the layer in about one run in ten
/// on a box with the layer installed (bead gnoblin-wphw). A context that validates holds the seat from before its
/// instance is made until after its instance is destroyed, so while it is alive no other thread makes, destroys or calls
/// a validated device. A thread that already holds the seat takes it again, which the layer cannot object to: one thread
/// never races with itself. Contexts that do not validate never touch the layer and never wait: a release build, or a
/// compositor with one renderer for all its outputs, is not affected.
pub(super) struct ValidationSeat;

impl ValidationSeat {
    /// Takes the seat for this thread, waiting while another thread holds it.
    pub(super) fn take() -> Self {
        let me = std::thread::current().id();
        let mut held = SEAT.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match &mut *held {
                None => *held = Some((me, 1)),
                Some((holder, count)) if *holder == me => *count += 1,
                Some(_) => {
                    held = SEAT_FREE.wait(held).unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
            }
            return Self;
        }
    }
}

impl Drop for ValidationSeat {
    fn drop(&mut self) {
        let mut held = SEAT.lock().unwrap_or_else(PoisonError::into_inner);
        let vacated = match &mut *held {
            Some((_, count)) => {
                *count -= 1;
                *count == 0
            }
            None => false,
        };
        if vacated {
            *held = None;
            SEAT_FREE.notify_all();
        }
    }
}

impl Drop for VkContext {
    fn drop(&mut self) {
        // SAFETY: every resource made on the device holds an `Rc` to this context, so none
        // is alive here; waiting for the queue first covers work that was still in flight
        // when the renderer was dropped. The allocator frees its blocks while the device is
        // there to take them, and the timeline goes before the device that made it. The messenger is destroyed before the
        // instance that owns it, and its sink is released after, once the layer cannot call it.
        unsafe {
            let _ = self.device.device_wait_idle();
            self.memory.shutdown();
            self.timeline.destroy(&self.device);
            self.device.destroy_device(None);
            if let Some(messenger) = self.messenger.take() {
                messenger.loader.destroy_debug_utils_messenger(messenger.handle, None);
                drop(Arc::from_raw(messenger.sink));
            }
            self.instance.destroy_instance(None);
        }
    }
}

/// The debug messenger callback: keeps what a test must fail on.
unsafe extern "system" fn collect(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    kinds: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    user: *mut c_void,
) -> vk::Bool32 {
    let wanted = severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
        || (severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::WARNING)
            && kinds.contains(vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION));
    if !wanted || data.is_null() || user.is_null() {
        return vk::FALSE;
    }
    // The loader reports through the same messenger, for example an installed driver for hardware this machine does not
    // have ("Call to 'vkEnumeratePhysicalDevices' in ICD ... failed"). That says nothing about this renderer's use of the
    // device, so it is not kept.
    // SAFETY: the layer passes a valid callback structure for the duration of the call.
    let id_name = unsafe { (*data).p_message_id_name };
    // SAFETY: a non-null id name is a NUL-terminated string valid for the duration of the call.
    if !id_name.is_null() && unsafe { CStr::from_ptr(id_name) }.to_bytes() == b"Loader Message" {
        return vk::FALSE;
    }
    // SAFETY: the layer passes a valid callback structure for the duration of the call and
    // `user` is the `Arc` the context leaked for this messenger, alive until it is destroyed.
    let (text, sink) = unsafe {
        let message = (*data).p_message;
        let text = if message.is_null() {
            String::new()
        } else {
            CStr::from_ptr(message).to_string_lossy().into_owned()
        };
        (text, &*(user as *const Mutex<Vec<String>>))
    };
    sink.lock().unwrap_or_else(PoisonError::into_inner).push(text);
    vk::FALSE
}

impl VkContext {
    /// Loads the loader, creates an instance and a device and returns the context.
    ///
    /// # Errors
    ///
    /// [`VulkanError::NoLoader`], [`VulkanError::NoDevice`] or [`VulkanError::Driver`].
    pub(super) fn create(options: &VulkanOptions) -> Result<Self, VulkanError> {
        // SAFETY: loading a shared library runs its initialisers; the system loader and a
        // path the caller named are the only libraries opened.
        let loaded = unsafe {
            match &options.loader {
                Loader::System => Entry::load(),
                Loader::Library(path) => Entry::load_from(path),
            }
        };
        let entry = loaded.map_err(|error| VulkanError::NoLoader {
            reason: error.to_string(),
        })?;
        let messages = Arc::new(Mutex::new(Vec::new()));
        let wants_validation = match options.validation {
            Validation::Off => false,
            Validation::Auto | Validation::Synchronized => cfg!(debug_assertions) && validation_layer_present(&entry),
        };
        // Held until this function returns on a failure, and by the context for its life on success: either way it is
        // let go after the instance is destroyed.
        let seat = wants_validation.then(ValidationSeat::take);
        let synchronized = wants_validation && options.validation == Validation::Synchronized;
        let (instance, messenger) = match create_instance(&entry, wants_validation, synchronized, &messages) {
            Ok(created) => created,
            Err(error @ VulkanError::Driver { .. }) if wants_validation => {
                // A layer that is listed but cannot load must not take the renderer down.
                log::warn!(area = "render", %error, "the Vulkan validation layer could not be enabled");
                create_instance(&entry, false, false, &messages)?
            }
            Err(error) => return Err(error),
        };
        let validating = messenger.is_some();
        let seat = seat.filter(|_| validating);
        match build(entry, instance, messenger, messages, validating, &options.device) {
            Ok(mut context) => {
                context._seat = seat;
                Ok(context)
            }
            Err(failure) => {
                let (error, entry, instance, messenger) = *failure;
                // SAFETY: nothing was created on this instance besides the messenger, and the
                // loader library (`entry`) is dropped last, after the instance that uses it.
                unsafe {
                    if let Some(messenger) = messenger {
                        messenger.loader.destroy_debug_utils_messenger(messenger.handle, None);
                        drop(Arc::from_raw(messenger.sink));
                    }
                    instance.destroy_instance(None);
                }
                drop(entry);
                drop(seat);
                Err(error)
            }
        }
    }

    /// The failure a test asked for on the next texture allocation, if it is due.
    #[cfg(test)]
    pub(super) fn texture_fault(&self) -> Option<vk::Result> {
        let (skip, result) = self.faults.texture_allocation.get()?;
        if skip == 0 {
            self.faults.texture_allocation.set(None);
            Some(result)
        } else {
            self.faults.texture_allocation.set(Some((skip - 1, result)));
            None
        }
    }

    /// Submits one command buffer and returns the timeline value it signals when it has finished; it also signals the
    /// binary semaphore `extra` then, when there is one (a scan-out write's, whose payload leaves as a `sync_file`).
    ///
    /// Nothing waits: the caller keeps what the buffer uses alive until [`VkContext::completed`] reaches the value, and
    /// waits for it ([`VkContext::wait`]) only when it must read what the buffer wrote.
    ///
    /// # Errors
    ///
    /// The driver's result: a lost device, or out of memory.
    pub(super) fn submit_signalling(
        &self,
        cmd: vk::CommandBuffer,
        extra: Option<vk::Semaphore>,
    ) -> Result<u64, vk::Result> {
        #[cfg(test)]
        if let Some(result) = self.faults.submit.take() {
            return Err(result);
        }
        let value = self.timeline.submitted() + 1;
        let buffers = [cmd];
        let mut signals = vec![self.timeline.semaphore()];
        // A binary semaphore's value is ignored, but the list is as long as the semaphores.
        let mut signal_values = vec![value];
        if let Some(extra) = extra {
            signals.push(extra);
            signal_values.push(0);
        }
        #[cfg(test)]
        let gate = self.faults.gate.take();
        #[cfg(not(test))]
        let gate: Option<(vk::Semaphore, u64)> = None;
        let waits: Vec<vk::Semaphore> = gate.iter().map(|(semaphore, _)| *semaphore).collect();
        let wait_values: Vec<u64> = gate.iter().map(|(_, value)| *value).collect();
        let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; waits.len()];
        let mut timeline = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values)
            .signal_semaphore_values(&signal_values);
        let submit = vk::SubmitInfo::default()
            .command_buffers(&buffers)
            .wait_semaphores(&waits)
            .wait_dst_stage_mask(&stages)
            .signal_semaphores(&signals)
            .push_next(&mut timeline);
        // SAFETY: the queue belongs to this device and is used from this thread only; the buffer is in the executable
        // state and everything it uses stays alive until the value is reached.
        unsafe { self.device.queue_submit(self.queue, &[submit], vk::Fence::null()) }?;
        self.timeline.record(value);
        RenderCounters::add(&self.memory.counters.submits, 1);
        Ok(value)
    }

    /// Waits until the timeline has reached `value`, which is a frame's: a value of 0 is none.
    ///
    /// # Errors
    ///
    /// `TIMEOUT` after [`WAIT_TIMEOUT`], which the caller treats as a lost device, and the driver's result otherwise.
    pub(super) fn wait(&self, value: u64) -> Result<(), vk::Result> {
        if value == 0 || self.completed() >= value {
            return Ok(());
        }
        let semaphores = [self.timeline.semaphore()];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default().semaphores(&semaphores).values(&values);
        let nanoseconds = u64::try_from(WAIT_TIMEOUT.as_nanos()).unwrap_or(u64::MAX);
        // SAFETY: the semaphore is this context's timeline, and `value` is one it was asked to signal.
        unsafe { self.device.wait_semaphores(&info, nanoseconds) }
    }

    /// The highest timeline value the GPU has reached: every frame up to it has finished. A device that cannot say is
    /// taken to have finished nothing.
    pub(super) fn completed(&self) -> u64 {
        // SAFETY: a plain query of this context's timeline.
        unsafe { self.device.get_semaphore_counter_value(self.timeline.semaphore()) }.unwrap_or(0)
    }

    /// Waits until the device has finished everything submitted to it.
    pub(super) fn wait_idle(&self) {
        // SAFETY: a plain wait; a lost device returns an error, which leaves nothing to wait for.
        let _ = unsafe { self.device.device_wait_idle() };
    }

    /// What the validation layer has reported since the last call.
    pub(super) fn take_messages(&self) -> Vec<String> {
        std::mem::take(&mut *self.messages.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The instance the device was made from, for the physical-device queries of dmabuf import.
    pub(super) fn instance(&self) -> &Instance {
        &self.instance
    }

    /// Whether the context enabled the device extension `name` (one of [`DMABUF_EXTENSIONS`]).
    pub(super) fn has_extension(&self, name: &CStr) -> bool {
        self.extensions.contains(&name)
    }
}

/// Whether the loader lists the validation layer.
fn validation_layer_present(entry: &Entry) -> bool {
    // SAFETY: a plain query of the loader's layer list.
    let layers = unsafe { entry.enumerate_instance_layer_properties() }.unwrap_or_default();
    layers.iter().any(|layer| {
        // SAFETY: the driver NUL-terminates `layer_name` within its 256 bytes.
        let name = unsafe { CStr::from_ptr(layer.layer_name.as_ptr()) };
        name == VALIDATION_LAYER
    })
}

/// Creates the instance, with the validation layer and a messenger when `validation`, and its synchronisation checks when
/// `synchronized`.
fn create_instance(
    entry: &Entry,
    validation: bool,
    synchronized: bool,
    messages: &Arc<Mutex<Vec<String>>>,
) -> Result<(Instance, Option<Messenger>), VulkanError> {
    let application = vk::ApplicationInfo::default()
        .application_name(c"gnoblin")
        .api_version(vk::API_VERSION_1_2);
    let layers: [*const c_char; 1] = [VALIDATION_LAYER.as_ptr()];
    let mut extensions: Vec<*const c_char> = vec![debug_utils::NAME.as_ptr()];
    if synchronized {
        extensions.push(validation_features::NAME.as_ptr());
    }
    let sink = Arc::into_raw(Arc::clone(messages));
    let mut messenger_info = vk::DebugUtilsMessengerCreateInfoEXT::default()
        .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING)
        .message_type(
            vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
        )
        .pfn_user_callback(Some(collect))
        .user_data(sink as *mut c_void);
    let enabled_features = [vk::ValidationFeatureEnableEXT::SYNCHRONIZATION_VALIDATION];
    let mut features = vk::ValidationFeaturesEXT::default().enabled_validation_features(&enabled_features);
    let mut info = vk::InstanceCreateInfo::default().application_info(&application);
    if validation {
        info = info
            .enabled_layer_names(&layers)
            .enabled_extension_names(&extensions)
            .push_next(&mut messenger_info);
        if synchronized {
            info = info.push_next(&mut features);
        }
    }
    // SAFETY: `info` and everything it points to live until the call returns.
    let created = unsafe { entry.create_instance(&info, None) };
    let instance = match created {
        Ok(instance) => instance,
        Err(result) => {
            // SAFETY: `sink` is the pointer made above and nothing else holds it.
            drop(unsafe { Arc::from_raw(sink) });
            return Err(VulkanError::instance(result));
        }
    };
    if !validation {
        // SAFETY: as above, the sink was never handed to a messenger.
        drop(unsafe { Arc::from_raw(sink) });
        return Ok((instance, None));
    }
    let loader = debug_utils::Instance::new(entry, &instance);
    // SAFETY: the instance enabled the debug-utils extension just above.
    match unsafe { loader.create_debug_utils_messenger(&messenger_info, None) } {
        Ok(handle) => Ok((instance, Some(Messenger { loader, handle, sink }))),
        Err(result) => {
            // SAFETY: the instance has nothing else on it and the sink was not handed over.
            unsafe {
                drop(Arc::from_raw(sink));
                instance.destroy_instance(None);
            }
            Err(VulkanError::driver("vkCreateDebugUtilsMessengerEXT", result))
        }
    }
}

/// What a physical device offers, for the choice.
struct Candidate {
    device: vk::PhysicalDevice,
    family: u32,
    timestamp_bits: u32,
    info: DeviceInfo,
    /// The `dev_t` of the device's render node, when [`drm_nodes`] finds one.
    render_node: Option<u64>,
    cache_identity: CacheIdentity,
}

/// The error, the loader, the instance and the messenger when the device cannot be created, so
/// the caller can tear them down in order: the loader library must outlive the instance.
type Failure = Box<(VulkanError, Entry, Instance, Option<Messenger>)>;

/// Chooses a physical device and creates the logical device and the context.
fn build(
    entry: Entry,
    instance: Instance,
    messenger: Option<Messenger>,
    messages: Arc<Mutex<Vec<String>>>,
    validating: bool,
    choice: &DeviceChoice,
) -> Result<VkContext, Failure> {
    let candidate = match choose(&instance, choice) {
        Ok(candidate) => candidate,
        Err(error) => return Err(Box::new((error, entry, instance, messenger))),
    };
    log::debug!(area = "render", device = %candidate.info.name, kind = ?candidate.info.kind, "Vulkan device chosen");
    let priorities = [1.0_f32];
    let queues = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(candidate.family)
        .queue_priorities(&priorities)];
    let mut features = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
    let extensions = dmabuf_extensions(&instance, candidate.device);
    let names: Vec<*const c_char> = extensions.iter().map(|name| name.as_ptr()).collect();
    let info = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queues)
        .enabled_extension_names(&names)
        .push_next(&mut features);
    // SAFETY: the physical device came from this instance and `info` outlives the call.
    let device = match unsafe { instance.create_device(candidate.device, &info, None) } {
        Ok(device) => device,
        Err(result) => {
            let error = VulkanError::driver("vkCreateDevice", result);
            return Err(Box::new((error, entry, instance, messenger)));
        }
    };
    // SAFETY: the family was requested in `queues`, which asked for one queue.
    let queue = unsafe { device.get_device_queue(candidate.family, 0) };
    // SAFETY: a plain property query of a physical device of this instance.
    let properties = unsafe { instance.get_physical_device_properties(candidate.device) };
    let made = Memory::new(&instance, &device, candidate.device).and_then(|memory| {
        let timeline = Timeline::new(&device).map_err(|result| VulkanError::driver("vkCreateSemaphore", result));
        timeline.map(|timeline| (memory, timeline))
    });
    let (memory, timeline) = match made {
        Ok(made) => made,
        Err(error) => {
            // SAFETY: nothing was submitted to the device.
            unsafe { device.destroy_device(None) };
            return Err(Box::new((error, entry, instance, messenger)));
        }
    };
    let depth_format = depth_format(&instance, candidate.device);
    Ok(VkContext {
        _entry: entry,
        instance,
        messenger,
        device,
        queue,
        family: candidate.family,
        limits: properties.limits,
        timestamp_bits: candidate.timestamp_bits,
        info: candidate.info,
        cache_identity: candidate.cache_identity,
        messages,
        validating,
        memory,
        timeline,
        extensions,
        depth_format,
        render_node: candidate.render_node,
        physical: candidate.device,
        #[cfg(test)]
        faults: Faults::default(),
        _seat: None,
    })
}

/// Picks the device the renderer draws on.
fn choose(instance: &Instance, choice: &DeviceChoice) -> Result<Candidate, VulkanError> {
    // SAFETY: a plain query of the instance's physical devices.
    let devices = unsafe { instance.enumerate_physical_devices() }.map_err(|result| VulkanError::NoDevice {
        reason: format!("the loader could not list devices: {result:?}"),
    })?;
    if devices.is_empty() {
        return Err(VulkanError::NoDevice {
            reason: "the loader lists no device; no Vulkan driver is installed".to_owned(),
        });
    }
    let mut accepted: Vec<Candidate> = Vec::new();
    let mut refusals = Vec::new();
    for device in devices {
        // SAFETY: queries of a device this instance listed.
        let (properties, families) = unsafe {
            (
                instance.get_physical_device_properties(device),
                instance.get_physical_device_queue_family_properties(device),
            )
        };
        // SAFETY: the driver NUL-terminates the name.
        let name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let nodes = drm_nodes(instance, device);
        if let DeviceChoice::RenderNode(wanted) = choice
            && !nodes.contains(wanted)
        {
            refusals.push(format!("{name}: is not on the DRM node {wanted:#x}"));
            continue;
        }
        if let DeviceChoice::Named(wanted) = choice
            && !name.to_lowercase().contains(&wanted.to_lowercase())
        {
            refusals.push(format!("{name}: does not match `{wanted}`"));
            continue;
        }
        if properties.api_version < vk::API_VERSION_1_2 {
            refusals.push(format!(
                "{name}: speaks Vulkan {}.{}, and the renderer needs 1.2 for timeline semaphores",
                vk::api_version_major(properties.api_version),
                vk::api_version_minor(properties.api_version)
            ));
            continue;
        }
        if !timeline_semaphores(instance, device) {
            refusals.push(format!("{name}: has no timeline semaphores"));
            continue;
        }
        let Some(family) = families
            .iter()
            .position(|family| family.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        else {
            refusals.push(format!("{name}: no graphics queue"));
            continue;
        };
        if let Err(missing) = formats_supported(instance, device) {
            refusals.push(format!("{name}: {missing}"));
            continue;
        }
        accepted.push(Candidate {
            device,
            family: family as u32,
            timestamp_bits: if properties.limits.timestamp_compute_and_graphics == vk::TRUE {
                families[family].timestamp_valid_bits
            } else {
                0
            },
            info: DeviceInfo {
                identity: identity_of(instance, device, properties.api_version, &name),
                name,
                kind: GpuKind::from_vulkan(properties.device_type),
            },
            render_node: nodes.iter().copied().next(),
            cache_identity: CacheIdentity {
                vendor: properties.vendor_id,
                device: properties.device_id,
                uuid: properties.pipeline_cache_uuid,
            },
        });
    }
    accepted
        .into_iter()
        .max_by_key(|candidate| candidate.info.kind.rank())
        .ok_or_else(|| VulkanError::NoDevice {
            reason: refusals.join("; "),
        })
}

/// What the driver of `device` says draws: its `apiVersion`, `deviceName` (`name`), and the `driverName` and
/// `driverInfo` of `VkPhysicalDeviceDriverProperties`, which Vulkan 1.2 makes core.
fn identity_of(instance: &Instance, device: vk::PhysicalDevice, api_version: u32, name: &str) -> RendererIdentity {
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    {
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
        // SAFETY: a plain query of a device this instance listed, which speaks Vulkan 1.2, where the driver properties
        // are core.
        unsafe { instance.get_physical_device_properties2(device, &mut properties) };
    }
    // SAFETY: the driver NUL-terminates both strings within their arrays.
    let text = |chars: &[c_char]| unsafe { CStr::from_ptr(chars.as_ptr()) }.to_string_lossy().into_owned();
    RendererIdentity {
        kind: "vulkan",
        api_version: format!(
            "{}.{}.{}",
            vk::api_version_major(api_version),
            vk::api_version_minor(api_version),
            vk::api_version_patch(api_version)
        ),
        device: name.to_owned(),
        driver: text(&driver.driver_name),
        driver_info: text(&driver.driver_info),
    }
}

/// Whether the device can wait on and signal a timeline semaphore.
fn timeline_semaphores(instance: &Instance, device: vk::PhysicalDevice) -> bool {
    let mut timeline = vk::PhysicalDeviceVulkan12Features::default();
    let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut timeline);
    // SAFETY: a plain query of a device this instance listed, which speaks Vulkan 1.2.
    unsafe { instance.get_physical_device_features2(device, &mut features) };
    timeline.timeline_semaphore == vk::TRUE
}

/// Whether the device can use the formats the renderer needs.
fn formats_supported(instance: &Instance, device: vk::PhysicalDevice) -> Result<(), String> {
    let needs = [
        (
            TARGET_FORMAT,
            vk::FormatFeatureFlags::COLOR_ATTACHMENT
                | vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND
                | vk::FormatFeatureFlags::TRANSFER_SRC
                | vk::FormatFeatureFlags::TRANSFER_DST
                | vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        ),
        (
            SHM_FORMAT,
            vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
                | vk::FormatFeatureFlags::TRANSFER_DST,
        ),
    ];
    for (format, features) in needs {
        // SAFETY: a plain query of a device this instance listed.
        let properties = unsafe { instance.get_physical_device_format_properties(device, format) };
        if !properties.optimal_tiling_features.contains(features) {
            return Err(format!("{format:?} lacks {features:?}"));
        }
    }
    Ok(())
}

/// The `dev_t` of a device's render node and then its primary node.
///
/// `VK_EXT_physical_device_drm` names them. A driver without it, or a layer that hides it (RenderDoc's capture layer, which
/// `ENABLE_VULKAN_RENDERDOC_CAPTURE=1` turns on for every Vulkan program), leaves the device with no node: clients would be
/// served the dmabuf protocol with no main device, which Xwayland's glamor refuses, and explicit sync would not be offered.
/// Such a device still names its PCI address (`VK_EXT_pci_bus_info`), and sysfs lists the DRM nodes of that PCI device.
fn drm_nodes(instance: &Instance, device: vk::PhysicalDevice) -> Vec<u64> {
    // SAFETY: a plain query of a device this instance listed.
    let present = unsafe { instance.enumerate_device_extension_properties(device) }.unwrap_or_default();
    let has = |wanted: &CStr| {
        present.iter().any(|extension| {
            // SAFETY: the driver NUL-terminates `extension_name` within its 256 bytes.
            unsafe { CStr::from_ptr(extension.extension_name.as_ptr()) == wanted }
        })
    };
    if has(c"VK_EXT_physical_device_drm") {
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        {
            let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
            // SAFETY: the extension is present, so the structure may be chained; the device is one this instance listed.
            unsafe { instance.get_physical_device_properties2(device, &mut properties) };
        }
        let node = |major: i64, minor: i64| rustix::fs::makedev(major as u32, minor as u32);
        let mut nodes = Vec::new();
        if drm.has_render == vk::TRUE {
            nodes.push(node(drm.render_major, drm.render_minor));
        }
        if drm.has_primary == vk::TRUE {
            nodes.push(node(drm.primary_major, drm.primary_minor));
        }
        return nodes;
    }
    if !has(c"VK_EXT_pci_bus_info") {
        return Vec::new();
    }
    let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
    {
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut pci);
        // SAFETY: the extension is present, so the structure may be chained; the device is one this instance listed.
        unsafe { instance.get_physical_device_properties2(device, &mut properties) };
    }
    let address = format!(
        "{:04x}:{:02x}:{:02x}.{:x}",
        pci.pci_domain, pci.pci_bus, pci.pci_device, pci.pci_function
    );
    let nodes = pci_drm_nodes(Path::new("/sys/bus/pci/devices"), &address);
    if !nodes.is_empty() {
        log::info!(
            area = "render",
            pci = %address,
            "the driver names no DRM node (VK_EXT_physical_device_drm is missing or hidden by a layer); the nodes of its PCI device are used"
        );
    }
    nodes
}

/// The `dev_t` of the render node and then the primary node sysfs lists for the PCI device at `address`
/// (`domain:bus:device.function`) under `devices` (`/sys/bus/pci/devices`): its `drm/renderD*/dev` and `drm/card*/dev`,
/// each `major:minor`.
fn pci_drm_nodes(devices: &Path, address: &str) -> Vec<u64> {
    let Ok(entries) = std::fs::read_dir(devices.join(address).join("drm")) else {
        return Vec::new();
    };
    let mut render = None;
    let mut primary = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let slot = if name.starts_with("renderD") {
            &mut render
        } else if name
            .strip_prefix("card")
            .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
        {
            &mut primary
        } else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(entry.path().join("dev")) else {
            continue;
        };
        if let Some((major, minor)) = text.trim().split_once(':')
            && let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor.parse::<u32>())
        {
            slot.get_or_insert(rustix::fs::makedev(major, minor));
        }
    }
    render.into_iter().chain(primary).collect()
}

/// The depth-stencil format the device can draw into, `D24S8` first.
fn depth_format(instance: &Instance, device: vk::PhysicalDevice) -> Option<vk::Format> {
    [vk::Format::D24_UNORM_S8_UINT, vk::Format::D32_SFLOAT_S8_UINT]
        .into_iter()
        .find(|format| {
            // SAFETY: a plain query of a device this instance listed.
            let properties = unsafe { instance.get_physical_device_format_properties(device, *format) };
            properties
                .optimal_tiling_features
                .contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT)
        })
}

/// The extensions of [`DMABUF_EXTENSIONS`] the device has, in that order.
///
/// `VK_EXT_external_memory_dma_buf` needs `VK_KHR_external_memory_fd`, so it is left out without it; the others stand on
/// Vulkan 1.2 alone.
fn dmabuf_extensions(instance: &Instance, device: vk::PhysicalDevice) -> Vec<&'static CStr> {
    // SAFETY: a plain query of a device this instance listed.
    let present = unsafe { instance.enumerate_device_extension_properties(device) }.unwrap_or_default();
    let has = |wanted: &CStr| {
        present.iter().any(|extension| {
            // SAFETY: the driver NUL-terminates `extension_name` within its 256 bytes.
            unsafe { CStr::from_ptr(extension.extension_name.as_ptr()) == wanted }
        })
    };
    DMABUF_EXTENSIONS
        .iter()
        .copied()
        .filter(|name| has(name))
        .filter(|name| *name != c"VK_EXT_external_memory_dma_buf" || has(c"VK_KHR_external_memory_fd"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::pci_drm_nodes;

    /// Writes `dev` files the way sysfs lists a PCI GPU's DRM nodes under `0000:2d:00.0/drm`.
    fn sysfs(nodes: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temporary directory");
        for (name, dev) in nodes {
            let dir = root.path().join("0000:2d:00.0/drm").join(name);
            std::fs::create_dir_all(&dir).expect("node directory");
            std::fs::write(dir.join("dev"), format!("{dev}\n")).expect("dev file");
        }
        root
    }

    #[test]
    fn a_pci_device_names_its_render_node_first_then_its_card() {
        let root = sysfs(&[("card1", "226:1"), ("controlD65", "226:65"), ("renderD128", "226:128")]);
        assert_eq!(
            pci_drm_nodes(root.path(), "0000:2d:00.0"),
            [rustix::fs::makedev(226, 128), rustix::fs::makedev(226, 1)]
        );
    }

    #[test]
    fn a_pci_device_without_drm_nodes_names_none() {
        let root = sysfs(&[("renderD128", "226:128")]);
        assert!(pci_drm_nodes(root.path(), "0000:01:00.0").is_empty());
        let unreadable = sysfs(&[("renderD128", "not a number")]);
        assert!(pci_drm_nodes(unreadable.path(), "0000:2d:00.0").is_empty());
    }
}
