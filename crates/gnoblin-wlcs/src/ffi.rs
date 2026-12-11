//! The wlcs C ABI (`wlcs/display_server.h`, `pointer.h`, `touch.h`, `keyboard.h`) over the safe [`ConformanceSession`].
//!
//! wlcs loads the library, reads the `wlcs_server_integration` symbol and calls the function tables below. Every
//! `unsafe` block in the crate is here, for one of three reasons: a raw pointer wlcs handed back is dereferenced, a
//! `libwayland-client` function of wlcs's own process is called on a test client's display (to place its window), or the
//! compositor's process is told to end with the harness ([`end_with_parent`]). Each states which.
//!
//! The layouts are the headers' at version 4 of `WlcsDisplayServer`, and a `#[repr(C)]` struct that wlcs reads is
//! always the first field of the object it lives in, so a pointer to one is a pointer to the other.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::os::unix::process::CommandExt as _;
use std::process::{self, Command};
use std::ptr;
use std::sync::OnceLock;

use crate::harness::{ConformanceSession, HARNESS_GLOBAL, Injector, TouchPhase};

/// `wl_fixed_t`: signed 24.8 fixed point.
type WlFixed = i32;

/// Rounds a `wl_fixed_t` to whole pixels, which is the unit the session's pointer and touch positions are in.
fn fixed_to_pixels(value: WlFixed) -> i32 {
    value.saturating_add(128) >> 8
}

const WLCS_DISPLAY_SERVER_VERSION: u32 = 4;
const WLCS_SERVER_INTEGRATION_VERSION: u32 = 1;
const WLCS_INTEGRATION_DESCRIPTOR_VERSION: u32 = 1;
const WLCS_POINTER_VERSION: u32 = 1;
const WLCS_TOUCH_VERSION: u32 = 1;
const WLCS_KEYBOARD_VERSION: u32 = 1;

/// `struct wl_message`.
#[repr(C)]
struct WlMessage {
    name: *const c_char,
    signature: *const c_char,
    types: *const *const WlInterface,
}

/// `struct wl_interface`.
#[repr(C)]
pub struct WlInterface {
    name: *const c_char,
    version: c_int,
    method_count: c_int,
    methods: *const WlMessage,
    event_count: c_int,
    events: *const WlMessage,
}

/// The requests of `wlcs_harness_v1` (`protocol/wlcs-harness.xml`), in its order. Only `destroy` and `place` are sent from
/// here, and neither makes an object, so no argument names an interface.
struct HarnessRequests([WlMessage; 3]);

/// The argument types of every request: none names an interface this side needs.
struct NoTypes([*const WlInterface; 3]);

/// The interface of the harness's global, as `libwayland-client` marshals it.
struct HarnessInterface(WlInterface);

// SAFETY (for the three): they hold pointers to `'static` C string literals and to the statics below, and nothing mutates them.
unsafe impl Sync for HarnessRequests {}
unsafe impl Sync for NoTypes {}
unsafe impl Sync for HarnessInterface {}

static NO_TYPES: NoTypes = NoTypes([ptr::null(); 3]);

static HARNESS_REQUESTS: HarnessRequests = HarnessRequests([
    WlMessage {
        name: c"destroy".as_ptr(),
        signature: c"".as_ptr(),
        types: NO_TYPES.0.as_ptr(),
    },
    WlMessage {
        name: c"place".as_ptr(),
        signature: c"oii".as_ptr(),
        types: NO_TYPES.0.as_ptr(),
    },
    WlMessage {
        name: c"settle".as_ptr(),
        signature: c"n".as_ptr(),
        types: NO_TYPES.0.as_ptr(),
    },
]);

static HARNESS_INTERFACE: HarnessInterface = HarnessInterface(WlInterface {
    name: c"wlcs_harness_v1".as_ptr(),
    version: 1,
    method_count: 3,
    methods: HARNESS_REQUESTS.0.as_ptr(),
    event_count: 0,
    events: ptr::null(),
});

/// `wl_registry.bind`, `wlcs_harness_v1.destroy` and `.place`.
const REGISTRY_BIND: u32 = 0;
const HARNESS_DESTROY: u32 = 0;
const HARNESS_PLACE: u32 = 1;
/// `wl_display.get_registry`.
const DISPLAY_GET_REGISTRY: u32 = 1;
/// `WL_MARSHAL_FLAG_DESTROY`.
const MARSHAL_FLAG_DESTROY: u32 = 1;

/// `struct wl_registry_listener`.
#[repr(C)]
struct RegistryListener {
    global: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *const c_char, u32),
    global_remove: unsafe extern "C" fn(*mut c_void, *mut c_void, u32),
}

static REGISTRY_LISTENER: RegistryListener = RegistryListener {
    global: registry_global,
    global_remove: registry_global_remove,
};

unsafe extern "C" {
    // SAFETY (for every one): they are `libwayland-client`'s, which the wlcs executable links, so they resolve when it loads
    // this library. They are called only from `place_on_display`, on the display and surface wlcs handed to
    // `position_window_absolute` and on the queue, wrapper and proxies made from them there.
    fn wl_display_create_queue(display: *mut c_void) -> *mut c_void;
    fn wl_display_roundtrip_queue(display: *mut c_void, queue: *mut c_void) -> c_int;
    fn wl_event_queue_destroy(queue: *mut c_void);
    fn wl_proxy_create_wrapper(proxy: *mut c_void) -> *mut c_void;
    fn wl_proxy_wrapper_destroy(wrapper: *mut c_void);
    fn wl_proxy_set_queue(proxy: *mut c_void, queue: *mut c_void);
    fn wl_proxy_get_version(proxy: *mut c_void) -> u32;
    fn wl_proxy_add_listener(proxy: *mut c_void, implementation: *const c_void, data: *mut c_void) -> c_int;
    fn wl_proxy_destroy(proxy: *mut c_void);
    fn wl_proxy_marshal_flags(
        proxy: *mut c_void,
        opcode: u32,
        interface: *const WlInterface,
        version: u32,
        flags: u32,
        ...
    ) -> *mut c_void;
    static wl_registry_interface: WlInterface;
}

/// `wl_registry.global`: remembers the name of the harness's global in the `Option<u32>` `data` points at.
unsafe extern "C" fn registry_global(data: *mut c_void, _: *mut c_void, name: u32, interface: *const c_char, _: u32) {
    // SAFETY: `interface` is a NUL-terminated string libwayland lends for the call.
    let interface = unsafe { CStr::from_ptr(interface) };
    if interface.to_bytes() == HARNESS_GLOBAL.as_bytes() {
        // SAFETY: `place_on_display` set `data` to a live `Option<u32>` of its own for as long as the registry dispatches.
        unsafe { *data.cast::<Option<u32>>() = Some(name) };
    }
}

unsafe extern "C" fn registry_global_remove(_: *mut c_void, _: *mut c_void, _: u32) {}

/// Sends `wlcs_harness_v1.place` for `surface` on `display`, the test client's own connection, and returns once the compositor
/// has dispatched it. `false` when the session does not serve the harness's global.
///
/// Everything happens on a queue of its own, so the client's events stay queued for the client, and every object made here is
/// let go before the call returns: the global's object is destroyed, the registry is let go on this side only (it has no
/// destructor request), and the queue and the display's wrapper are freed.
///
/// # Safety
///
/// `display` must be a live `wl_display` and `surface` a live `wl_surface` proxy of it, as wlcs passes them.
unsafe fn place_on_display(display: *mut c_void, surface: *mut c_void, x: c_int, y: c_int) -> bool {
    // SAFETY: the caller's contract makes `display` live; each object below is made here and used before it is let go.
    unsafe {
        let queue = wl_display_create_queue(display);
        let wrapper = wl_proxy_create_wrapper(display);
        wl_proxy_set_queue(wrapper, queue);
        let registry = wl_proxy_marshal_flags(
            wrapper,
            DISPLAY_GET_REGISTRY,
            &raw const wl_registry_interface,
            wl_proxy_get_version(wrapper),
            0,
            ptr::null_mut::<c_void>(),
        );
        let mut global: Option<u32> = None;
        wl_proxy_add_listener(
            registry,
            (&raw const REGISTRY_LISTENER).cast(),
            (&raw mut global).cast(),
        );
        wl_display_roundtrip_queue(display, queue);
        let placed = if let Some(name) = global {
            let manager = wl_proxy_marshal_flags(
                registry,
                REGISTRY_BIND,
                &raw const HARNESS_INTERFACE.0,
                1,
                0,
                name,
                HARNESS_INTERFACE.0.name,
                1_u32,
                ptr::null_mut::<c_void>(),
            );
            wl_proxy_marshal_flags(manager, HARNESS_PLACE, ptr::null(), 1, 0, surface, x, y);
            wl_proxy_marshal_flags(manager, HARNESS_DESTROY, ptr::null(), 1, MARSHAL_FLAG_DESTROY);
            wl_display_roundtrip_queue(display, queue) >= 0
        } else {
            false
        };
        wl_proxy_destroy(registry);
        wl_proxy_wrapper_destroy(wrapper);
        wl_event_queue_destroy(queue);
        placed
    }
}

/// Has the process `command` starts get SIGKILL when the thread that started it ends, so a wlcs process that crashes takes its
/// compositor with it.
pub(crate) fn end_with_parent(command: &mut Command) {
    // SAFETY: the closure runs in the child between `fork` and `exec` and makes one `prctl` call, which is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
                .map_err(std::io::Error::from)
        });
    }
}

/// `WlcsExtensionDescriptor`.
#[repr(C)]
pub struct WlcsExtensionDescriptor {
    name: *const c_char,
    version: u32,
}

// SAFETY: the name points at a `'static` C string literal and nothing mutates the table.
unsafe impl Sync for WlcsExtensionDescriptor {}

impl WlcsExtensionDescriptor {
    /// An entry for a protocol the session advertises, at the highest version it serves.
    pub(crate) const fn new(name: &'static CStr, version: u32) -> Self {
        Self {
            name: name.as_ptr(),
            version,
        }
    }

    /// The protocol's name.
    pub(crate) fn name(&self) -> &'static str {
        // SAFETY: `new` is the only constructor and it takes a `'static` C string.
        unsafe { CStr::from_ptr(self.name) }.to_str().unwrap_or("")
    }

    /// The highest version the session serves.
    pub(crate) fn version(&self) -> u32 {
        self.version
    }
}

/// `WlcsIntegrationDescriptor`.
#[repr(C)]
pub struct WlcsIntegrationDescriptor {
    version: u32,
    num_extensions: usize,
    supported_extensions: *const WlcsExtensionDescriptor,
}

// SAFETY: the table it points at is `'static` and read-only.
unsafe impl Sync for WlcsIntegrationDescriptor {}

/// Declares the protocols the session serves, each at the highest version it advertises.
///
/// The table is what wlcs reads to decide which tests to skip, so it lists exactly what a client's registry shows
/// and the crate's `descriptor` test fails when the two differ.
macro_rules! extensions {
    ($(($name:literal, $version:literal)),* $(,)?) => {
        static EXTENSIONS: [WlcsExtensionDescriptor; [$($name),*].len()] =
            [$(WlcsExtensionDescriptor::new($name, $version)),*];
    };
}

extensions![
    (c"ext_background_effect_manager_v1", 1),
    (c"ext_data_control_manager_v1", 1),
    (c"ext_foreign_toplevel_image_capture_source_manager_v1", 1),
    (c"ext_foreign_toplevel_list_v1", 1),
    (c"ext_idle_notifier_v1", 2),
    (c"ext_image_copy_capture_manager_v1", 1),
    (c"ext_output_image_capture_source_manager_v1", 1),
    (c"ext_session_lock_manager_v1", 1),
    (c"ext_workspace_manager_v1", 1),
    (c"gtk_shell1", 7),
    (c"mutter_x11_interop", 1),
    (c"org_kde_kwin_appmenu_manager", 2),
    (c"org_kde_kwin_server_decoration_manager", 1),
    (c"wl_compositor", 5),
    (c"wl_data_device_manager", 3),
    (c"wl_output", 4),
    (c"wl_seat", 9),
    (c"wl_shm", 2),
    (c"wl_subcompositor", 1),
    (c"wp_alpha_modifier_v1", 1),
    (c"wp_color_manager_v1", 1),
    (c"wp_color_representation_manager_v1", 1),
    (c"wp_content_type_manager_v1", 1),
    (c"wp_cursor_shape_manager_v1", 2),
    (c"wp_fifo_manager_v1", 1),
    (c"wp_fractional_scale_manager_v1", 1),
    (c"wp_presentation", 2),
    (c"wp_security_context_manager_v1", 1),
    (c"wp_single_pixel_buffer_manager_v1", 1),
    (c"wp_tearing_control_manager_v1", 1),
    (c"wp_viewporter", 1),
    (c"xdg_activation_v1", 1),
    (c"xdg_system_bell_v1", 1),
    (c"xdg_toplevel_icon_manager_v1", 1),
    (c"xdg_toplevel_tag_manager_v1", 1),
    (c"xdg_wm_base", 7),
    (c"xdg_wm_dialog_v1", 1),
    (c"zwlr_data_control_manager_v1", 2),
    (c"zwlr_foreign_toplevel_manager_v1", 3),
    (c"zwlr_gamma_control_manager_v1", 1),
    (c"zwlr_layer_shell_v1", 5),
    (c"zwlr_output_manager_v1", 4),
    (c"zwlr_output_power_manager_v1", 1),
    (c"zwlr_screencopy_manager_v1", 3),
    (c"zwlr_virtual_pointer_manager_v1", 2),
    (c"zwp_idle_inhibit_manager_v1", 1),
    (c"zwp_input_method_manager_v2", 1),
    (c"zwp_keyboard_shortcuts_inhibit_manager_v1", 1),
    (c"zwp_pointer_constraints_v1", 1),
    (c"zwp_pointer_gestures_v1", 3),
    (c"zwp_primary_selection_device_manager_v1", 1),
    (c"zwp_relative_pointer_manager_v1", 1),
    (c"zwp_tablet_manager_v2", 1),
    (c"zwp_text_input_manager_v3", 1),
    (c"zwp_virtual_keyboard_manager_v1", 1),
    (c"zxdg_decoration_manager_v1", 1),
    (c"zxdg_exporter_v2", 1),
    (c"zxdg_importer_v2", 1),
    (c"zxdg_output_manager_v1", 3),
];

static DESCRIPTOR: WlcsIntegrationDescriptor = WlcsIntegrationDescriptor {
    version: WLCS_INTEGRATION_DESCRIPTOR_VERSION,
    num_extensions: EXTENSIONS.len(),
    supported_extensions: EXTENSIONS.as_ptr(),
};

/// `WlcsPointer`.
#[repr(C)]
pub struct WlcsPointer {
    version: u32,
    move_absolute: unsafe extern "C" fn(*mut WlcsPointer, WlFixed, WlFixed),
    move_relative: unsafe extern "C" fn(*mut WlcsPointer, WlFixed, WlFixed),
    button_up: unsafe extern "C" fn(*mut WlcsPointer, c_int),
    button_down: unsafe extern "C" fn(*mut WlcsPointer, c_int),
    destroy: unsafe extern "C" fn(*mut WlcsPointer),
}

/// A pointer device: the table wlcs calls and the injector behind it.
#[repr(C)]
struct Pointer {
    table: WlcsPointer,
    injector: Injector,
}

/// `WlcsTouch`.
#[repr(C)]
pub struct WlcsTouch {
    version: u32,
    touch_down: unsafe extern "C" fn(*mut WlcsTouch, WlFixed, WlFixed),
    touch_move: unsafe extern "C" fn(*mut WlcsTouch, WlFixed, WlFixed),
    touch_up: unsafe extern "C" fn(*mut WlcsTouch),
    destroy: unsafe extern "C" fn(*mut WlcsTouch),
}

/// A touch device: the table wlcs calls, its injector and the slot its one point uses.
///
/// `x` and `y` remember where the point was last, because a lift reports the position it was last at.
#[repr(C)]
struct Touch {
    table: WlcsTouch,
    injector: Injector,
    slot: u32,
    x: i32,
    y: i32,
}

/// `WlcsKeyboard`.
#[repr(C)]
pub struct WlcsKeyboard {
    version: u32,
    key_down: unsafe extern "C" fn(*mut WlcsKeyboard, c_int),
    key_up: unsafe extern "C" fn(*mut WlcsKeyboard, c_int),
    destroy: unsafe extern "C" fn(*mut WlcsKeyboard),
}

/// A keyboard device: the table wlcs calls and the injector behind it.
#[repr(C)]
struct Keyboard {
    table: WlcsKeyboard,
    injector: Injector,
}

/// `WlcsDisplayServer`, version 4.
#[repr(C)]
pub struct WlcsDisplayServer {
    version: u32,
    start: unsafe extern "C" fn(*mut WlcsDisplayServer),
    stop: unsafe extern "C" fn(*mut WlcsDisplayServer),
    create_client_socket: unsafe extern "C" fn(*mut WlcsDisplayServer) -> c_int,
    position_window_absolute: unsafe extern "C" fn(*mut WlcsDisplayServer, *mut c_void, *mut c_void, c_int, c_int),
    create_pointer: unsafe extern "C" fn(*mut WlcsDisplayServer) -> *mut WlcsPointer,
    create_touch: unsafe extern "C" fn(*mut WlcsDisplayServer) -> *mut WlcsTouch,
    get_descriptor: unsafe extern "C" fn(*const WlcsDisplayServer) -> *const WlcsIntegrationDescriptor,
    /// Optional; this integration provides `start` instead.
    start_on_this_thread: Option<unsafe extern "C" fn(*mut WlcsDisplayServer, *mut c_void)>,
    create_keyboard: unsafe extern "C" fn(*mut WlcsDisplayServer) -> *mut WlcsKeyboard,
}

/// The compositor behind the table. The table is first, so wlcs's pointer is also this object's.
#[repr(C)]
struct DisplayServer {
    table: WlcsDisplayServer,
    harness: OnceLock<ConformanceSession>,
}

/// `WlcsServerIntegration`.
#[repr(C)]
pub struct WlcsServerIntegration {
    version: u32,
    create_server: unsafe extern "C" fn(c_int, *mut *const c_char) -> *mut WlcsDisplayServer,
    destroy_server: unsafe extern "C" fn(*mut WlcsDisplayServer),
}

// SAFETY: the struct holds a version and two function pointers, all immutable.
unsafe impl Sync for WlcsServerIntegration {}

/// The symbol wlcs looks up.
#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
pub static wlcs_server_integration: WlcsServerIntegration = WlcsServerIntegration {
    version: WLCS_SERVER_INTEGRATION_VERSION,
    create_server,
    destroy_server,
};

/// The compositor of a display server wlcs called, or a refusal wlcs cannot recover from.
///
/// # Safety
///
/// `server` must be a pointer [`create_server`] returned and [`destroy_server`] has not freed.
unsafe fn harness<'a>(server: *mut WlcsDisplayServer) -> &'a ConformanceSession {
    // SAFETY: the caller's contract; the table is the object's first field.
    let object = unsafe { &*server.cast::<DisplayServer>() };
    object.harness.get().unwrap_or_else(|| {
        eprintln!("gnoblin-wlcs: the display server was used before `start`");
        process::abort();
    })
}

unsafe extern "C" fn create_server(_argc: c_int, _argv: *mut *const c_char) -> *mut WlcsDisplayServer {
    let object = Box::new(DisplayServer {
        table: WlcsDisplayServer {
            version: WLCS_DISPLAY_SERVER_VERSION,
            start,
            stop,
            create_client_socket,
            position_window_absolute,
            create_pointer,
            create_touch,
            get_descriptor,
            start_on_this_thread: None,
            create_keyboard,
        },
        harness: OnceLock::new(),
    });
    Box::into_raw(object).cast()
}

unsafe extern "C" fn destroy_server(server: *mut WlcsDisplayServer) {
    if server.is_null() {
        return;
    }
    // SAFETY: `create_server` made it with `Box::new` and wlcs calls this once; dropping the harness stops the
    // session if `stop` did not.
    drop(unsafe { Box::from_raw(server.cast::<DisplayServer>()) });
}

unsafe extern "C" fn start(server: *mut WlcsDisplayServer) {
    // SAFETY: `create_server`'s pointer, not yet freed.
    let object = unsafe { &*server.cast::<DisplayServer>() };
    match ConformanceSession::start() {
        Ok(started) => {
            let _ = object.harness.set(started);
        }
        Err(reason) => {
            eprintln!("gnoblin-wlcs: {reason}");
            process::abort();
        }
    }
}

unsafe extern "C" fn stop(server: *mut WlcsDisplayServer) {
    // SAFETY: `create_server`'s pointer, not yet freed.
    unsafe { harness(server) }.stop();
}

unsafe extern "C" fn create_client_socket(server: *mut WlcsDisplayServer) -> c_int {
    // SAFETY: `create_server`'s pointer, not yet freed.
    match unsafe { harness(server) }.client_socket() {
        Ok(fd) => fd,
        Err(error) => {
            eprintln!("gnoblin-wlcs: no client socket: {error}");
            -1
        }
    }
}

unsafe extern "C" fn position_window_absolute(
    server: *mut WlcsDisplayServer,
    client: *mut c_void,
    surface: *mut c_void,
    x: c_int,
    y: c_int,
) {
    // SAFETY: `create_server`'s pointer, not yet freed.
    let harness = unsafe { harness(server) };
    // The window policy places a new window once it hears of it; a placement made before that would be overwritten.
    harness.settle();
    // SAFETY: `client` is the client's `wl_display` and `surface` its `wl_surface`, both live for the call.
    let placed = unsafe { place_on_display(client, surface, x, y) };
    if placed {
        harness.settle();
    } else {
        eprintln!("gnoblin-wlcs: no window placed at {x},{y}: the session does not serve {HARNESS_GLOBAL}");
    }
}

unsafe extern "C" fn create_pointer(server: *mut WlcsDisplayServer) -> *mut WlcsPointer {
    // SAFETY: `create_server`'s pointer, not yet freed.
    let injector = unsafe { harness(server) }.injector();
    Box::into_raw(Box::new(Pointer {
        table: WlcsPointer {
            version: WLCS_POINTER_VERSION,
            move_absolute: pointer_move_absolute,
            move_relative: pointer_move_relative,
            button_up: pointer_button_up,
            button_down: pointer_button_down,
            destroy: pointer_destroy,
        },
        injector,
    }))
    .cast()
}

/// The device a pointer table belongs to.
///
/// # Safety
///
/// `table` must be a pointer [`create_pointer`] returned and [`pointer_destroy`] has not freed.
unsafe fn pointer<'a>(table: *mut WlcsPointer) -> &'a Pointer {
    // SAFETY: the caller's contract; the table is the device's first field.
    unsafe { &*table.cast::<Pointer>() }
}

unsafe extern "C" fn pointer_move_absolute(table: *mut WlcsPointer, x: WlFixed, y: WlFixed) {
    // SAFETY: wlcs passes the pointer it was given.
    unsafe { pointer(table) }
        .injector
        .pointer_move_to(fixed_to_pixels(x), fixed_to_pixels(y));
}

unsafe extern "C" fn pointer_move_relative(table: *mut WlcsPointer, dx: WlFixed, dy: WlFixed) {
    // SAFETY: wlcs passes the pointer it was given.
    unsafe { pointer(table) }
        .injector
        .pointer_move_by(fixed_to_pixels(dx), fixed_to_pixels(dy));
}

unsafe extern "C" fn pointer_button_up(table: *mut WlcsPointer, button: c_int) {
    // SAFETY: wlcs passes the pointer it was given.
    unsafe { pointer(table) }
        .injector
        .pointer_button(button.unsigned_abs(), false);
}

unsafe extern "C" fn pointer_button_down(table: *mut WlcsPointer, button: c_int) {
    // SAFETY: wlcs passes the pointer it was given.
    unsafe { pointer(table) }
        .injector
        .pointer_button(button.unsigned_abs(), true);
}

unsafe extern "C" fn pointer_destroy(table: *mut WlcsPointer) {
    // SAFETY: `create_pointer` made it with `Box::new` and wlcs destroys it once.
    drop(unsafe { Box::from_raw(table.cast::<Pointer>()) });
}

unsafe extern "C" fn create_touch(server: *mut WlcsDisplayServer) -> *mut WlcsTouch {
    // SAFETY: `create_server`'s pointer, not yet freed.
    let harness = unsafe { harness(server) };
    Box::into_raw(Box::new(Touch {
        table: WlcsTouch {
            version: WLCS_TOUCH_VERSION,
            touch_down,
            touch_move,
            touch_up,
            destroy: touch_destroy,
        },
        injector: harness.injector(),
        slot: harness.next_touch_slot(),
        x: 0,
        y: 0,
    }))
    .cast()
}

/// The device a touch table belongs to.
///
/// # Safety
///
/// `table` must be a pointer [`create_touch`] returned and [`touch_destroy`] has not freed, and no other reference
/// to the device may be live: wlcs calls one device from one thread at a time.
unsafe fn touch<'a>(table: *mut WlcsTouch) -> &'a mut Touch {
    // SAFETY: the caller's contract; the table is the device's first field.
    unsafe { &mut *table.cast::<Touch>() }
}

unsafe extern "C" fn touch_down(table: *mut WlcsTouch, x: WlFixed, y: WlFixed) {
    // SAFETY: wlcs passes the pointer it was given.
    let device = unsafe { touch(table) };
    (device.x, device.y) = (touch_pixels(x), touch_pixels(y));
    device.injector.touch(device.slot, device.x, device.y, TouchPhase::Down);
}

unsafe extern "C" fn touch_move(table: *mut WlcsTouch, x: WlFixed, y: WlFixed) {
    // SAFETY: wlcs passes the pointer it was given.
    let device = unsafe { touch(table) };
    (device.x, device.y) = (touch_pixels(x), touch_pixels(y));
    device
        .injector
        .touch(device.slot, device.x, device.y, TouchPhase::Motion);
}

unsafe extern "C" fn touch_up(table: *mut WlcsTouch) {
    // SAFETY: wlcs passes the pointer it was given.
    let device = unsafe { touch(table) };
    device.injector.touch(device.slot, device.x, device.y, TouchPhase::Up);
}

unsafe extern "C" fn touch_destroy(table: *mut WlcsTouch) {
    // SAFETY: `create_touch` made it with `Box::new` and wlcs destroys it once.
    drop(unsafe { Box::from_raw(table.cast::<Touch>()) });
}

/// A touch coordinate, in whole pixels.
///
/// wlcs's `Touch::down_at(int, int)` passes its integers straight to a parameter the header types `wl_fixed_t`
/// (the conversion `wlcs::Pointer` applies is missing for touch), so the value that arrives is already whole pixels.
fn touch_pixels(value: WlFixed) -> i32 {
    value
}

unsafe extern "C" fn create_keyboard(server: *mut WlcsDisplayServer) -> *mut WlcsKeyboard {
    // SAFETY: `create_server`'s pointer, not yet freed.
    let injector = unsafe { harness(server) }.injector();
    Box::into_raw(Box::new(Keyboard {
        table: WlcsKeyboard {
            version: WLCS_KEYBOARD_VERSION,
            key_down,
            key_up,
            destroy: keyboard_destroy,
        },
        injector,
    }))
    .cast()
}

unsafe extern "C" fn key_down(table: *mut WlcsKeyboard, scancode: c_int) {
    // SAFETY: wlcs passes the pointer it was given; the table is the device's first field.
    unsafe { &*table.cast::<Keyboard>() }
        .injector
        .key(scancode.unsigned_abs(), true);
}

unsafe extern "C" fn key_up(table: *mut WlcsKeyboard, scancode: c_int) {
    // SAFETY: wlcs passes the pointer it was given; the table is the device's first field.
    unsafe { &*table.cast::<Keyboard>() }
        .injector
        .key(scancode.unsigned_abs(), false);
}

unsafe extern "C" fn keyboard_destroy(table: *mut WlcsKeyboard) {
    // SAFETY: `create_keyboard` made it with `Box::new` and wlcs destroys it once.
    drop(unsafe { Box::from_raw(table.cast::<Keyboard>()) });
}

unsafe extern "C" fn get_descriptor(_server: *const WlcsDisplayServer) -> *const WlcsIntegrationDescriptor {
    ptr::addr_of!(DESCRIPTOR)
}

/// The protocols the descriptor lists, as `(name, version)`, for the crate's own tests.
#[must_use]
pub fn extensions() -> Vec<(&'static str, u32)> {
    EXTENSIONS.iter().map(|entry| (entry.name(), entry.version())).collect()
}
