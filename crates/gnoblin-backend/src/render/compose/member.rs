//! The tree classes the composer makes nodes of, and the properties it writes and reads back on them, as the `tree`
//! schema spells them.
//!
//! They are constants rather than literals because a rename in the schema must be one change here, not a write the
//! schema refuses on every node. Each class has a module of the properties the composer uses on it, and
//! [`WRITTEN`] pairs each class with them; a property every class inherits from `node` is in [`node`] once.
//! `gnoblin-compositor`'s `the_composers_tree_members_are_the_schemas` holds [`WRITTEN`] to the schema catalog the
//! compositor serves, so a rename fails that test until it is made here.

/// Defines each name as a constant and lists them all in `ALL`.
macro_rules! names {
    ($($(#[$doc:meta])* $name:ident = $text:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = $text;)*
        /// Every name this module defines.
        pub const ALL: &[&str] = &[$($name),*];
    };
}

/// The classes of the nodes the composer makes.
pub mod class {
    names! {
        /// The generic node: the plugin's root.
        NODE = "node";
        /// A window's node.
        WINDOW = "window";
        /// An output's node.
        SCREEN = "screen";
        /// The main wl_seat's node.
        SEAT = "seat";
        /// The session lock's node.
        LOCK = "lock";
        /// A popup's, a subsurface's or a layer surface's node.
        SURFACE = "surface";
        /// A plugin's picture. The composer makes none; it draws them and tells each the scale to render at.
        BUFFER = "buffer";
    }
}

/// Each class the composer makes with the properties it uses on it, beyond those of [`node`].
pub const WRITTEN: &[(&str, &[&str])] = &[
    (class::NODE, node::ALL),
    (class::WINDOW, window::ALL),
    (class::SCREEN, screen::ALL),
    (class::SEAT, seat::ALL),
    (class::LOCK, lock::ALL),
    (class::SURFACE, surface::ALL),
    (class::BUFFER, buffer::ALL),
];

/// The properties of `node`, which every class inherits.
pub mod node {
    names! {
        /// The node's name. A screen's is `output-N`; the seat's is the wl_seat's.
        NAME = "name";
        /// The left edge, in logical pixels.
        X = "x";
        /// The top edge, in logical pixels.
        Y = "y";
        /// The width, in logical pixels.
        WIDTH = "width";
        /// The height, in logical pixels.
        HEIGHT = "height";
        /// Whether the node is drawn.
        VISIBLE = "visible";
        /// Whether a capture may not show the node and what is below it.
        SECURE = "secure";
        /// The effects the renderer does not draw, and why.
        SKIPPED = "skipped";
    }
}

/// The properties of `buffer` the composer writes.
pub mod buffer {
    names! {
        /// The scale the plugin renders the picture at.
        BUFFER_SCALE = "buffer_scale";
    }
}

/// The properties of `window`.
pub mod window {
    names! {
        /// The client's title.
        TITLE = "title";
        /// The client's app id.
        APP_ID = "app_id";
        /// Whether it holds keyboard focus.
        FOCUSED = "focused";
        /// Whether it is fullscreen.
        FULLSCREEN = "fullscreen";
        /// Whether it is maximised.
        MAXIMISED = "maximised";
        /// Whether it is minimised.
        MINIMISED = "minimised";
        /// Whether the plugin tiled it.
        TILED = "tiled";
        /// Whether its client stopped answering pings.
        UNRESPONSIVE = "unresponsive";
        /// The window this one is a dialog of.
        PARENT_WINDOW = "parent_window";
        /// Whether it opened on a launcher's token.
        FROM_LAUNCHER = "from_launcher";
        /// What kind of toplevel it is.
        KIND = "kind";
        /// Whether it is an X11 client's.
        XWAYLAND = "xwayland";
        /// The class of an X11 window's `WM_CLASS`.
        X11_CLASS = "x11_class";
        /// The instance of an X11 window's `WM_CLASS`.
        X11_INSTANCE = "x11_instance";
        /// The decoration the compositor answered.
        DECORATION = "decoration";
        /// The decoration the client asked for.
        DECORATION_WANTED = "decoration_wanted";
        /// The DBus service of its application menu.
        APPMENU_SERVICE = "appmenu_service";
        /// The DBus path of its application menu.
        APPMENU_PATH = "appmenu_path";
        /// How the plugin paces the client.
        FRAME_POLICY = "frame_policy";
        /// The rate a `throttle` policy paces at.
        FRAME_RATE = "frame_rate";
        /// Whether `presented` is stamped.
        REPORT_PRESENTED = "report_presented";
        /// When the frame that showed it reached the screen.
        PRESENTED = "presented";
        /// The identifier it is published under on the foreign-toplevel list.
        TOPLEVEL_ID = "toplevel_id";
        /// The rectangle its subtree draws into.
        EXTENT = "extent";
        /// How long the plugin keeps the window's node after its client closed it, by destroying or unmapping it.
        LINGER_MS = "linger_ms";
        /// Whether the client closed the window while its node lingers.
        CLOSED = "closed";
        /// The region its client asked to have blurred behind it.
        BLUR_REGION = "blur_region";
        /// The size its client drew.
        COMMITTED_SIZE = "committed_size";
        /// The sizes its client says it can be drawn at.
        SIZE_HINTS = "size_hints";
        /// The edges a plugin is moving in a resize.
        RESIZE_EDGES = "resize_edges";
        /// The edges its client is told are tiled.
        TILED_EDGES = "tiled_edges";
    }
}

/// The properties of `screen`.
pub mod screen {
    names! {
        /// The maker.
        MAKE = "make";
        /// The model.
        MODEL = "model";
        /// The mode, as `WxH@Hz`.
        MODE = "mode";
        /// The scale the user set.
        OUTPUT_SCALE = "output_scale";
        /// The supersampling factor.
        SUPERSAMPLE = "supersample";
        /// The scale pictures are drawn at: the scale times the supersampling factor.
        EFFECTIVE_SCALE = "effective_scale";
        /// The transform.
        TRANSFORM = "transform";
        /// Whether it is the primary output.
        PRIMARY = "primary";
        /// Whether the output is on.
        ENABLED = "enabled";
        /// The connector.
        CONNECTOR = "connector";
        /// The identity of the monitor.
        IDENTITY = "identity";
        /// The output this one mirrors.
        MIRROR_OF = "mirror_of";
        /// The bytes of the output's render target.
        GPU_MEMORY_TARGET_BYTES = "gpu_memory_target_bytes";
        /// The bytes of the renderer's scratch targets.
        GPU_MEMORY_SCRATCH_BYTES = "gpu_memory_scratch_bytes";
        /// The bytes of the renderer's upload staging.
        GPU_MEMORY_STAGING_BYTES = "gpu_memory_staging_bytes";
        /// The bytes of the Views' textures.
        GPU_MEMORY_VIEWS_BYTES = "gpu_memory_views_bytes";
        /// The bytes capture keeps of the last frame.
        GPU_MEMORY_CAPTURE_BYTES = "gpu_memory_capture_bytes";
        /// The output's total.
        GPU_MEMORY_BYTES = "gpu_memory_bytes";
        /// The bytes the session's clients hold.
        GPU_MEMORY_CLIENTS_BYTES = "gpu_memory_clients_bytes";
        /// The session's memory budget.
        GPU_MEMORY_BUDGET_BYTES = "gpu_memory_budget_bytes";
        /// How many allocations the budget refused.
        GPU_MEMORY_REFUSED_TOTAL = "gpu_memory_refused_total";
        /// How many bytes were evicted from caches.
        GPU_MEMORY_EVICTED_TOTAL = "gpu_memory_evicted_total";
        /// Whether the plugin wants the panel lit.
        POWERED = "powered";
        /// Whether the plugin wants the output to show black.
        BLACK_OUT = "black_out";
        /// The colour transform the plugin wants on the output (a night light), 20 numbers or none.
        COLOUR_MATRIX = "colour_matrix";
        /// The mean draw time of the period's frames, in milliseconds.
        FRAME_DRAW_MS = "frame_draw_ms";
        /// The longest draw time of the period, in milliseconds.
        FRAME_DRAW_MAX_MS = "frame_draw_max_ms";
        /// The mean presentation interval of the period, in milliseconds.
        FRAME_INTERVAL_MS = "frame_interval_ms";
        /// The longest presentation interval of the period, in milliseconds.
        FRAME_INTERVAL_MAX_MS = "frame_interval_max_ms";
        /// The frames that missed a refresh since the output appeared.
        FRAME_MISSED_TOTAL = "frame_missed_total";
        /// The frames presented since the output appeared.
        FRAME_PRESENTED_TOTAL = "frame_presented_total";
        /// Whether the plugin wants to hear each presented frame.
        FRAME_EVENTS = "frame_events";
        /// The last presented frame's sequence number.
        FRAME_SEQUENCE = "frame_sequence";
        /// The last presented frame's draw time, in milliseconds.
        FRAME_LAST_DRAW_MS = "frame_last_draw_ms";
        /// The last presented frame's interval, in milliseconds.
        FRAME_LAST_INTERVAL_MS = "frame_last_interval_ms";
        /// Whether the last presented frame missed a refresh.
        FRAME_LAST_MISSED = "frame_last_missed";
        /// When the last presented frame reached the screen, in milliseconds of `CLOCK_MONOTONIC`.
        FRAME_LAST_PRESENTED_MS = "frame_last_presented_ms";
        /// The renderer kind: `gles`, `vulkan` or `software`.
        RENDERER_KIND = "renderer_kind";
        /// The graphics API version the renderer's context or device offers.
        RENDERER_API_VERSION = "renderer_api_version";
        /// The device, as the driver names it.
        RENDERER_DEVICE = "renderer_device";
        /// The driver's name for itself.
        RENDERER_DRIVER = "renderer_driver";
        /// What the driver says of its version.
        RENDERER_DRIVER_INFO = "renderer_driver_info";
        /// The strips taken off the output's edges, whoever reserves them: top, right, bottom, left.
        RESERVED = "reserved";
        /// The strips the plugins' own bars take, added up by the std library: top, right, bottom, left.
        RESERVE = "reserve";
        /// The rectangle windows are placed in, which a plugin writes: x, y, width, height, or none for the whole output.
        AREA = "area";
    }
}

/// The properties of `seat`.
pub mod seat {
    names! {
        /// The pointer's left position.
        POINTER_X = "pointer_x";
        /// The pointer's top position.
        POINTER_Y = "pointer_y";
        /// The screen under the pointer.
        SCREEN = "screen";
        /// The node with keyboard focus.
        FOCUS = "focus";
        /// The input devices.
        DEVICE = "device";
        /// The keyboard layouts the session switches between.
        INPUT_SOURCES = "input_sources";
        /// The index of the layout in use.
        ACTIVE_INPUT_SOURCE = "active_input_source";
        /// Whether motion is reduced.
        REDUCED_MOTION = "reduced_motion";
        /// The effect kinds the renderer draws.
        EFFECT_KINDS = "effect_kinds";
        /// Whether the tree accepts a `shader` effect.
        USER_SHADERS = "user_shaders";
        /// Whether the plugin draws decorations.
        DECORATIONS_AVAILABLE = "decorations_available";
        /// The workspace the plugin declared active.
        ACTIVE_WORKSPACE = "active_workspace";
        /// Whether the compositor's own window animations play.
        BUILTIN_MOTION = "builtin_motion";
        /// The scope of the plugin's input grab.
        GRABBED = "grabbed";
        /// The plugin's cursor shape.
        CURSOR_SHAPE = "cursor_shape";
        /// The plugin's cursor image.
        CURSOR_IMAGE = "cursor_image";
        /// The plugin's cursor hotspot, left.
        CURSOR_HOTSPOT_X = "cursor_hotspot_x";
        /// The plugin's cursor hotspot, top.
        CURSOR_HOTSPOT_Y = "cursor_hotspot_y";
        /// Whether the plugin hid the cursor.
        CURSOR_HIDDEN = "cursor_hidden";
        /// The workspaces the desktop has.
        DESKTOP_WORKSPACES = "desktop_workspaces";
        /// Which workspace each output shows.
        SHOWN_WORKSPACES = "shown_workspaces";
        /// Whether the focused window has an enabled text input.
        TEXT_INPUT = "text_input";
        /// The enabled text input's caret: x, y, width, height, or none.
        CARET = "caret";
    }
}

/// The properties of `lock`.
pub mod lock {
    names! {
        /// The session lock's state.
        STATE = "state";
        /// Whether the plugin's lock screen is up.
        ENGAGED = "engaged";
    }
}

/// The properties of `surface`.
pub mod surface {
    names! {
        /// `toplevel`, `popup`, `subsurface` or `layer`.
        ROLE = "role";
        /// Whether the surface is mapped.
        MAPPED = "mapped";
        /// Whether the plugin places it.
        PLACEMENT_OVERRIDE = "placement_override";
        /// The plugin's order among its siblings.
        STACK = "stack";
        /// The strip the plugin reserves for it.
        RESERVE = "reserve";
        /// A layer surface's namespace.
        NAMESPACE = "namespace";
        /// A layer surface's layer.
        LAYER = "layer";
        /// The edges a layer surface is anchored to.
        ANCHOR = "anchor";
        /// A layer surface's margins.
        MARGIN = "margin";
        /// The size a layer surface asked for.
        REQUESTED_SIZE = "requested_size";
        /// A layer surface's exclusive zone.
        EXCLUSIVE_ZONE = "exclusive_zone";
        /// Whether the pointer passes through a layer surface.
        POINTER_THROUGH = "pointer_through";
    }
}
