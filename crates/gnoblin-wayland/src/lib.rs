//! Smithay protocol handlers, one module per protocol.
//!
//! This is the Wayland engine: the first slice
//! that runs. It serves a real client over a real socket and drives the real
//! handlers, so what it proves is a round trip rather than a compile.
//!
//! # What runs
//!
//! - [`Server`] owns a calloop event loop, a Wayland display, a backend and the
//!   compositor state, and starts with a socket path of your choosing.
//! - [`gnoblin_backend::headless::Headless`] is the backend that makes the session
//!   runnable anywhere: no DRM, no GPU, one virtual output with a settable size.
//! - The globals are `wl_compositor`, `wl_subcompositor`, `wl_shm`, `wl_output`
//!   (with `zxdg_output_manager_v1`), `wl_seat` with a keyboard and a pointer,
//!   `xdg_shell`, `ext_session_lock_manager_v1`, `wp_viewporter` and
//!   `zxdg_decoration_manager_v1`.
//! - [`Server::with_xwayland`] adds X11: `xwayland-shell-v1`, the Xwayland keyboard grab
//!   manager, the data device Smithay's X11 window manager needs and the Xwayland process
//!   itself. The decisions are `gnoblin-xwayland`'s: this crate spawns, configures and
//!   performs, and asks `gnoblin_backend::x11` what each X11 event means. A restart after
//!   a crash is the session's policy, and a server that never becomes ready is a failure
//!   rather than a hang.
//! - Window state is the compositor's own record, kept by a window-manager provider (`gnoblin-wm-api`'s
//!   `WindowManager`; [`Config::window_manager`] names it, `NullWm` with none). The stock provider is `gnoblin-std-wm`'s
//!   and the composition root registers it. Every map, unmap, configure, focus change and close is a call on the
//!   provider and comes back as an effect. While the plugin host holds the tree the record is only kept current and the plugin
//!   decides. Output rectangles come from `gnoblin-output`'s layout engine, so the record and the `wl_output` globals
//!   agree on where a monitor is.
//! - The frame path runs every iteration: the hook in `frame.rs` asks each output for its
//!   damage, and a client's committed `wl_shm` buffer reaches the output's pixels
//!   through the software renderer in `gnoblin-backend`. [`ControlHandle::screenshot`]
//!   reads those pixels back, which is what the pixel tests assert on.
//! - Session locking is `gnoblin-lock`'s: a lock request is an
//!   [`gnoblin_lock::Event`], the effects it returns are what `session_lock`
//!   performs, and a frame carrying the armed cover generation on every output is what
//!   lets the locker hear `locked`. While anything is covered the frame path describes
//!   the opaque cover instead of the desktop, input reaches the owner's lock surface or
//!   nothing, and
//!   [`State::capture`]/[`State::capture_allowed`]/[`State::selection_allowed`] say
//!   what a capture or clipboard path may do.
//! - Injected input is the seat's own path. [`InputSink`] is the input-only handle a
//!   producer outside this crate delivers through — the EIS server in `gnoblin-input` is
//!   the one the plan names — and what it queues becomes an [`gnoblin_backend::InputEvent`]
//!   at the backend's own input hook, so the lock gate, grabs, bindings and focus apply
//!   to it exactly as they apply to a device.
//!
//! # What is deliberately not here
//!
//! Interactive move and resize, drawing the lock surface itself and the
//! effects passes belong to later slices, and so does the capture and selection surface
//! the lock embargo guards. Nothing here is a stub that silently pretends to work: a
//! popup is placed, hit by the pointer, grabbed, dismissed and drawn above its window,
//! a decoration request is answered with server-side decorations only while the plugin host draws them
//! and with client-side decorations otherwise, and a frame is presented as
//! [`gnoblin_backend::Present::Nothing`] because a headless output scans out nothing —
//! the pixels are still composed and readable.
//!
//! # Protocols, and what is still missing
//!
//! The seat and input slice is served. Each entry below says what a client can rely on
//! today and what it still cannot.
//!
//! **Served, with a test in `tests/protocols.rs`:**
//!
//! - **`wp_fractional_scale_v1`** — a surface is told its output's preferred scale, and is
//!   told again when it moves to an output of another scale.
//! - **`wp_cursor_shape_v1`**: a client asks for a pointer shape by name, and the session draws
//!   it from the cursor theme at the pointer. A client that sets a surface with
//!   `wl_pointer.set_cursor` instead has that surface drawn (`cursor_surface.rs`).
//! - **`zwp_relative_pointer_v1`** — relative motion is delivered to a client that asked
//!   for it, alongside the ordinary absolute motion.
//! - **`zwp_pointer_gestures_v1`** — hold, pinch and swipe exist as the interfaces a client
//!   binds. No backend of this slice reports a touchpad gesture, so nothing is delivered
//!   through them yet; `gnoblin-input`'s recogniser is what will emit the events.
//! - **`zwp_pointer_constraints_v1`** — a lock and a confine are granted, the lock reports
//!   relative motion, focus moving away releases it, and a session lock releases every
//!   lock it holds.
//! - **`ext_idle_notify_v1`** — a notification fires after its timeout, a resumed input
//!   stops it, and an inhibitor suppresses the whole session's idleness without leaking
//!   past the surface that made it.
//! - **`zwp_idle_inhibit_manager_v1`** — the same inhibitors through the older protocol.
//! - **`zwp_keyboard_shortcuts_inhibit_manager_v1`** — an inhibitor is granted to the
//!   focused client and refused while the session is locked.
//! - **`wp_presentation`** — a client that asks for feedback is answered after the frame it
//!   described reached the output, with a timestamp read from the frame. A plugin that holds the
//!   tree can ask for the same instant on a window's node (`report_presented`, `presented`), and
//!   can pace a window's frame callbacks (`frame_policy`: `auto`, `hold`, `throttle`; see
//!   `frame_policy`).
//! - **`wp_content_type_v1`** — the hint a client sets is kept per surface and read back
//!   through [`State::content_type`], so a policy has one function to call. The frame path
//!   of this slice reads no content type: it composes and presents every surface alike.
//! - **`wp_single_pixel_buffer_v1`** — a one-pixel buffer is a complete buffer, which is
//!   what a solid background or a session lock's cover needs.
//! - **`zwp_linux_dmabuf_v1`** — a client shares a GPU buffer instead of copying pixels. The
//!   global exists only when the backend's renderer can import one (GLES on an EGL display
//!   with `EGL_EXT_image_dma_buf_import`): a software session serves shared memory alone,
//!   with version 4 feedback when the renderer has a render node and version 3 when it has
//!   none. Every buffer is imported before the client may use it. Tested against a stand-in
//!   importer in `tests/dmabuf.rs`, and against a real GBM buffer in `tests/dmabuf_gpu.rs`,
//!   which skips on a machine with no render node. A capture of a window that shows a GPU
//!   buffer reads the composed output, so it shows the window; a View of one draws its real
//!   pixels when the backend can read the buffer back and a grey mask otherwise. A closing
//!   window that shows one fades out drawing the buffer itself (`Closing.source` in the composer),
//!   proved against the stand-in only. The capture protocols offer a GPU buffer
//!   (`dma_buf`, `linux_dmabuf`) only when the backend can render into one
//!   (`tests/dmabuf_capture.rs`, against a stand-in GPU; `tests/dmabuf_capture_gpu.rs` on a device).
//! - **`wp_linux_drm_syncobj_v1`** — explicit sync: a client names an acquire and a release point of a DRM timeline for
//!   each dmabuf it commits. The global exists only when the backend's renderer reports when the GPU has finished with a
//!   buffer (`Capabilities::explicit_sync`, `Backend::buffers_retired`): Vulkan on a device with a render node whose kernel
//!   supports syncobj eventfds. A software Vulkan driver (lavapipe), GLES and the software renderer do not serve it. A
//!   commit waits for its acquire point without stalling the loop, and a release point is signalled when the GPU has
//!   retired the frames that may have read the buffer. Tested in `tests/syncobj.rs`: the offer and the protocol errors
//!   everywhere, the waits and releases on a machine with a DRM render node (a skip, with the reason, where there is none).
//! - **`wp_tearing_control_v1`** — the hint is kept per surface and read back through
//!   [`State::tearing_hint`]. A headless output presents nothing, so there is no vsync for
//!   it to lift and the hint has no visible effect.
//! - **`xdg_system_bell_v1`** — a ring is counted on the session snapshot, and flashes the screen
//!   when the visual bell is configured; the flash is suppressed while the session is locked.
//!   The request may name the surface that rang, which attributes the ring to its window.
//! - **`zwp_text_input_v3`** and **`zwp_input_method_v2`** — a text input is told it has
//!   focus, the input method is told when one is enabled, and a `commit_string` reaches the
//!   focused text input. A text input created on an already-focused surface is told it has
//!   focus too, which Smithay alone does not do.
//! - **`zwp_virtual_keyboard_v1`** — an injected key goes through
//!   [`State::deliver_virtual_key`]: a standing modal takes it as it takes a physical key, and
//!   otherwise it is routed through the same [`State::dispatch_key`] path, so a binding still
//!   wins over an on-screen keyboard.
//! - **xkb layouts, per-window layout memory and the router.** The document's
//!   `input-sources` become the keymap, a switch rebuilds it, a window remembers the layout
//!   it had when focus left it and gets it back when focus returns, and key delivery
//!   applies the evdev offset so a client's `keysym` is what the evdev code meant. The
//!   delivery order is `gnoblin-input`'s: grab, binding, client.
//!
//! **Not served, and not pretended:**
//!
//! - **Touch gestures that carry data.** The seat serves `wl_touch` points (down, motion, up,
//!   cancel) and a point goes to the window under it. `wl_touch.shape` and
//!   `wl_touch.orientation` are never sent: the backends of this slice report position only.
//! - **Pointer gestures that carry data.** The gesture interfaces bind, but no hold, pinch or
//!   swipe ever arrives: the backends of this slice report motion, buttons, keys, scroll and
//!   touch points only.
//! - **Cursor drawing.** A `wp_cursor_shape_v1` or `wl_cursor` request is recorded and never
//!   painted, for the same reason: a headless output has no pointer plane.
//! - **Text input on a surface that is not a `xdg_toplevel`** — there is no input-panel or
//!   popup text input path, and an input method's popups are recorded for a renderer that
//!   does not draw them yet.
//! - **`zwp_input_method_v1`** (the original, deprecated input-method protocol). Only v2 is
//!   served.
//! - **Idle inhibition by a client's own request** beyond what the two protocols above
//!   state: the session's idleness is `gnoblin-input`'s counter, and a protocol inhibitor is
//!   the only way to hold it.
//!
//! # Failure modes first
//!
//! Each entry names the integration test in `tests/real_client.rs` unless it says
//! otherwise; the session lock's own list is at the top of
//! `session_lock` and its tests are in `tests/session_lock.rs`.
//!
//! 1. **A client crash leaves a mapped ghost window.** A client that disconnects
//!    without destroying its toplevel has its resources destroyed by the display, so
//!    `toplevel_destroyed` runs and the window leaves the window manager:
//!    `a_client_that_disconnects_leaves_no_ghost_window`.
//! 2. **A configure is sent but never acknowledged and the session stalls.** Nothing
//!    waits for an acknowledgement: the unacknowledging client keeps its own window
//!    unconfigured and every other client keeps working, including a second configure
//!    for the client that never acked the first:
//!    `a_configure_that_is_never_acknowledged_does_not_stall_the_session`.
//! 3. **A window maps outside every output.** Placement is the window manager's, and
//!    it places inside the work area; with no output connected at all the window is
//!    refused rather than placed at a made-up position, and the session keeps
//!    running: `a_window_with_no_output_to_land_on_is_not_managed` and the geometry
//!    assertion in `a_real_client_maps_a_window_and_gets_focus`.
//! 4. **An `xdg_popup` grab arrives without a parent.** A parentless popup has
//!    nothing that can ever dismiss it, so Smithay refuses the commit as a protocol
//!    error on that client and the session keeps serving everyone else; a grab on a
//!    tracked popup takes the keyboard and the pointer follows its client, and ends
//!    when another client is pressed on or another window takes the keyboard:
//!    `a_popup_grab_without_a_parent_does_not_stop_the_session`,
//!    `a_popup_grab_on_a_tracked_parent_keeps_the_popup`,
//!    `a_grabbed_popup_takes_the_keyboard_and_a_new_window_ends_the_grab` and
//!    `grabbed_popups_are_dismissed_child_first_by_a_press_on_another_client`.
//! 5. **A protocol error from a client takes the whole compositor down.** A client
//!    that asks for a second role on one surface gets the error on its own
//!    connection, and another client still maps, is focused and is cleaned up:
//!    `a_protocol_error_from_a_client_does_not_stop_the_compositor`.
//! 6. **A frame is drawn for a window that has attached nothing.** A window with no
//!    committed buffer has no scene node and contributes no layer, and the copied
//!    buffer is never read as if it were pixels:
//!    `a_window_without_a_buffer_is_not_drawn` and
//!    `a_stride_padded_buffer_is_read_from_the_right_offsets` in `tests/render.rs`.
//! 7. **A move leaves the old pixels behind.** The scene damages both rectangles and
//!    the frame repaints exactly those:
//!    `moving_a_window_moves_its_pixels_and_clears_the_old_rectangle`.
//! 8. **An idle iteration repaints the output.** [`FrameStats`] counts iterations and
//!    frames separately, so a session with nothing to redraw leaves the frame count
//!    still: `an_idle_session_draws_no_frames` and `frame::tests`.
//! 9. **A rotated window is drawn as its bounding box, or a half-opaque one is drawn
//!    opaque.** The composer refuses the rotation and the renderer blends the
//!    opacity: `overlapping_windows_are_drawn_in_stacking_order` and
//!    `a_half_transparent_window_blends_with_the_background`.
//! 10. **A popup or a subsurface is not drawn.** The window's popups and subsurfaces are nodes of the
//!     scene under its own, drawn above it (or, for a subsurface placed below its parent, behind it) and
//!     damaged where they commit: `a_popup_hanging_past_its_window_is_drawn_above_it`,
//!     `a_subsurface_below_the_parent_is_drawn_behind_it` and
//!     `a_destroyed_popup_leaves_the_screen` in `tests/surface_tree.rs`.
//!
//! # Determinism
//!
//! Window identities are handed out in creation order, the window manager is
//! deterministic, and the only clock the protocol side reads is the serial counter.
//! A test therefore asserts on window order and geometry rather than on timing. The
//! session lock reads no clock either: its barrier is a generation counter, and the
//! loop's turn is the only thing that decides when a dead connection is noticed.

mod clock;
mod cursor;
mod cursor_surface;
mod decoration;
mod devices;
mod dispatch;
mod drag_icon;
mod extension;
mod foreign_toplevels;
mod frame;
mod frame_policy;
mod frame_stats;
mod frame_timing;
mod glue;
mod gpu_memory;
mod hot_region;
mod keyboard;
mod layer_draw;
mod layer_shell;
mod linger;
mod liveness;
mod lock_auth;
mod modal;
mod observation;
mod output_config;
mod output_control;
mod output_policy;
mod output_sections;
mod placement_hold;
mod plugin_cursor;
mod plugin_frames;
mod plugin_hooks;
mod plugin_protocols;
mod pointer_chord;
mod pointer_focus;
mod popup;
mod presentation;
mod process;
mod protocols;
mod renderer_identity;
mod request_drag;
mod request_guard;
mod request_tap;
mod screen_switches;
mod seat_figures;
mod seat_grab;
mod seat_inject;
mod seat_observe;
mod selection_bridge;
mod server;
mod session_lock;
mod shader_wake;
mod size_hold;
mod state;
mod subsurface_position;
mod surface_override;
mod surface_tree;
mod text_caret;
mod touch_gesture;
mod touchpad;
mod tree_frame;
mod view_capture;
mod wake;
mod window_rates;
mod window_request;
mod x11_root;
mod xwayland;

/// Clocks the frame and timeout code reads: the system clock, and a manual one for tests.
pub use clock::{Clock, ManualClock, SystemClock};
/// Frame counters, and the timeout a screenshot waits for before it gives up.
pub use frame::{FrameStats, SCREENSHOT_TIMEOUT, ShotRefusal};
/// The timing of one presented frame of one output.
pub use frame_timing::FrameTiming;
/// The compositor settings a provider sets: the composer's own knobs, entered through [`Config::settings`] and
/// [`ControlHandle::setting_set`].
pub use gnoblin_backend::render::compose::{MotionPolicy, Setting};
pub use gnoblin_lock::State as LockState;
/// Output configuration types the output management protocol reports and asks for.
pub use gnoblin_wayland_types::activation::ActivationDenial;
pub use gnoblin_wayland_types::output::{HeadInfo, HeadRequest, ModeInfo, ModeRequest};
/// What a session's window manager is made by, which `gnoblin-wm-api` defines.
pub use gnoblin_wm_api::WindowManagerFactory;
/// The memory budget: the bounds, the ledger that enforces them and what a reader sees of it.
pub use gpu_memory::{
    ClientMemory, DEFAULT_BUDGET_BYTES, DEFAULT_CLIENT_BYTES, DEFAULT_CLIENT_SURFACES, Ledger, LedgerSnapshot,
    MemoryAdmission, MemoryLimits, MemoryRefusal,
};
/// A modal dialog's state, and the events that change it.
pub use modal::{Modal, ModalEvent};
pub use observation::lock_state_name;
/// LedgerSnapshot types a reader observes, and the observer trait it implements.
pub use observation::{
    LockObservation, MenuAnchor, MenuRequest, MenuSource, ObservedCounts, ObservedLayer, ObservedOutput, ObservedSeat,
    ObservedWindow, ObservedWorkspace, Observer, PointerOwner, PointerSurface, SessionSnapshot,
};
pub use observation::{PresentAnswer, WindowChange, WindowChangeRefusal, WindowVisual, WindowVisualRefusal};
/// Output control: the trait a backend implements and the no-op default.
pub use output_control::{NoOutputControl, OutputControl};
/// Plugin hooks the compositor thread runs: input filters, hit tests, frame hooks and the protocols plugins serve.
pub use plugin_hooks::{
    AxisSource, FRAME_BUDGET, FilterContext, Filtered, FrameHook, FrameInfo, FramePhase, FrameRefusal, FrameWriter,
    HIT_TEST_BUDGET, Hit, HitTester, HookOwner, HookedInput, INPUT_BUDGET, InputFilter, PROTOCOL_BUDGET, PluginHooks,
    ScrollAxis, ScrollFrame, Verdict, monotonic_ns, monotonic_us,
};
/// The protocols plugins serve.
pub use plugin_protocols::{InArg, OutArg, ProtocolError, ProtocolEvent, ProtocolHandler, ProtocolMessage};
/// The plugin's `Seat.send_*` input and the way to the EIS endpoint that injects it.
pub use seat_inject::{SeatInjection, SeatInjector};
/// Server configuration, control handle, input sink, startup and loop errors.
pub use server::{
    CAST_TIMEOUT, Config, ControlHandle, CursorSettings, DEFAULT_SOCKET_NAME, FOCUS_TIMEOUT, InputSink, LockCheck,
    LoopError, MonitorSettings, Server, StartupError,
};
/// The dispatch glue a redirect implements.
///
/// `smithay`'s one-call `Dispatch2` and `GlobalDispatch2` plus the `delegate_dispatch2!`
/// that bridges them, re-exported because the redirect adapters reach the transport
/// through this crate: a compat adapter names its transport, never a second copy of
/// the library behind it.
pub use smithay::delegate_dispatch2;
/// Smithay's dispatch traits, which the redirect adapters implement through this crate.
pub use smithay::wayland::{Dispatch2, GlobalDispatch2};
/// The tree's frame boundary: the queue the plugin's transactions wait in, and the batch a
/// frame publishes for the plugin's mirror.
pub use tree_frame::{
    ChordEvent, ChordState, FrameTreeEvent, ObservedInput, PointerButtonEvent, PointerChordEvent, PointerChordPhase,
    RequestEdge, TREE_FRAME_BUDGET, TabletStep, TouchStep, TreeAnswer, TreeBatch, TreeFrame, TreeFrameInput, TreeHooks,
    TreeInput, TreeQueue, TreeRequest, keysym_name, keysym_text,
};

/// Protocol extension trait and host traits, with the activation and surface types they use.
pub use extension::{
    Activation, EdgesListener, Extension, ExtensionError, ResizableEdges, Shell1Host, Surface, Titlebar,
    TitlebarGesture, X11InteropHost,
};
/// The identity and the window process a client's surface belongs to.
pub use process::{KillRefusal, KillTarget, ProcessIdentity, WindowProcess};
/// A screen cast stream the compositor started for a consented session, and why one is refused.
pub use protocols::capture_shared::{CastRefusal, CastStream};
/// The session's state.
pub use state::State;
/// The X11 session that runs Xwayland.
pub use xwayland::XwaylandSession;

/// Access policy: which global a client role may bind, and the registration that records it.
pub use gnoblin_wayland_api::access::{Access, AccessPolicy, ClientRole, Global, Registration};
/// The observed blur rectangle that `ext-background-effect-v1` reports.
pub use gnoblin_wayland_protocols::ext_background_effect_v1::ExtBackgroundEffectV1ObservedBlurRect;

gnoblin_log::logger!(log = "wayland");

// The dispatch glue lives in `dispatch.rs`: the same `Dispatch` and `GlobalDispatch` impls
// `smithay::delegate_dispatch2!(State)` would write, with the `view` role's registry gate in
// `GlobalDispatch::can_view`. No protocol module carries its own delegate macro.
