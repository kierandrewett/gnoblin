import ael
import ael.impl
import ael.ref

# The hard product rules (AGENTS.md, "Hard product rules") that code and CI enforce: `cargo xtask no-ui`
# (xtask/src/no_ui.rs), `just core-only` (the CI job "Core without the std providers") and the plugin set of
# gnoblin-kdl.

ael.Component("ui_libraries") {
    external = True
    title = "UI and text libraries"
    statement = "Libraries that draw widgets, lay out text or rasterise 2D vectors, as xtask/src/no_ui.rs lists them in UI_LIBRARIES."
    description = "resvg and png are not on the list: the cursor theme and capture need them, and neither lays out text or draws a widget. xtask also lists tiny-skia as a direct dependency, but gnoblin-cursor rasterises SVG cursors through resvg's re-export resvg::tiny_skia, so tiny_skia is not an import specifier here. no_ui.rs matches a whole family (an entry, or an entry followed by - or _); ael matches exact names, so the packages below add the family members Cargo.lock holds, and a new member must be added here too."
}

ael.Constraint("gnoblin_draws_no_ui") {
    category = "policy"
    title = "Gnoblin draws no UI"
    statement = "No crate outside plugins/<name> and the devkit depends on a UI, text-layout or 2D-raster library, and no schema class is named after drawn UI."
    description = "cargo xtask no-ui checks every Cargo dependency kind and the schema class names (UI_WORDS such as menu, toast, button, titlebar). ael checks the same libraries over source imports. A plugin that shows UI renders into buffers the compositor composites, or starts an ordinary Wayland client."
    scope = [
        ref.component("foundation")
        ref.component("core_library")
        ref.component("std_library")
        ref.component("services_library")
        ref.component("compositor")
        ref.component("desktop_services")
        ref.component("portal")
        ref.component("compat")
    ]
}

ael.Constraint("there_are_no_shells") {
    category = "policy"
    title = "There are no shells"
    statement = "No package outside crates/protocols and crates/compat has the word shell in its name; everything is a plugin and many run at once."
    description = "Only external names keep the word: protocols such as xdg-shell and wlr-layer-shell, and the D-Bus interfaces the compat adapters implement."
    scope = [ref.component("core_library"), ref.component("std_library"), ref.component("services_library"), ref.component("compositor"), ref.component("bundled_plugins")]
}

ael.Constraint("no_built_in_fallback") {
    category = "policy"
    title = "No built-in fallback behaviour"
    statement = "The core holds no window policy: with no provider registered, NullWm keeps the window record and puts each window at the first output's origin at the size it drew, with no cascade, tiling or focus policy, and every portal dialog is refused no-ui."
    description = "A provider whose host thread hangs is refused provider-failed at its deadline while the compositor serves everything else. The core builds with no std crate linked (just core-only). std registers only the configuration observer through provider_register; placement, focus and the dialogs come from plugins."
    scope = [ref.component("desktop_policy"), ref.component("composition_root"), ref.component("provider_wire")]
}

ael.Constraint("config_kdl_is_the_only_control") {
    category = "policy"
    title = "config.kdl is the only control"
    statement = "The plugin set comes only from config.kdl: bundled plugins without a block in bundled order, except the opt-in bundled plugins (gnoblin_kdl::OPT_IN), which need a block, then every block in written order, and name false turns one off."
    description = "gnoblinctl's plugin verbs are list, call and check; none of them starts, stops, enables or disables a plugin."
    scope = [ref.component("kdl_reader"), ref.component("plugin_host"), ref.component("ctl")]
}

impl.Bind(ref.component("ui_libraries")) {
    packages = [
        "egui"
        "eframe"
        "epaint"
        "epaint_default_fonts"
        "iced"
        "iced_core"
        "iced_debug"
        "iced_futures"
        "iced_graphics"
        "iced_renderer"
        "iced_runtime"
        "iced_tiny_skia"
        "iced_widget"
        "slint"
        "gtk"
        "gtk4"
        "relm4"
        "cosmic_text"
        "fontdue"
        "ab_glyph"
        "rusttype"
        "femtovg"
        "parley"
        "swash"
        "glyphon"
        "skrifa"
        "vello"
        "druid"
        "xilem"
        "makepad"
        "fltk"
        "imgui"
    ]
}

impl.Bind(ref.constraint("gnoblin_draws_no_ui")) {
    verified_by = [
        impl.symbol("a_crate_with_a_ui_library_of_any_kind_is_refused")
        impl.symbol("a_bundled_plugin_may_use_a_ui_library")
        impl.symbol("a_class_named_after_drawn_ui_is_refused_by_word")
    ]
}

impl.Bind(ref.constraint("there_are_no_shells")) {
    verified_by = [impl.symbol("shell_names_are_refused_outside_the_protocol_and_compat_crates")]
}

impl.Bind(ref.constraint("no_built_in_fallback")) {
    verified_by = [
        impl.symbol("a_session_with_no_provider_places_every_window_at_the_origin_at_the_size_it_drew")
        impl.symbol("a_session_with_no_provider_has_no_focus_policy")
        impl.symbol("a_consent_request_is_refused_no_ui_by_a_session_with_no_provider")
        impl.symbol("a_consent_request_to_a_provider_whose_host_hangs_is_refused_and_the_compositor_goes_on")
    ]
}

impl.Bind(ref.constraint("config_kdl_is_the_only_control")) {
    verified_by = [
        impl.symbol("every_bundled_plugin_is_on_without_a_section_and_off_with_name_false")
        impl.symbol("every_block_that_is_not_a_core_section_is_a_plugin_section_in_the_order_written")
        impl.symbol("a_plugin_that_is_not_bundled_is_on_when_its_section_exists")
    ]
}
