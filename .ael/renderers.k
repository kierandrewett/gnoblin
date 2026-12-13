import ael
import ael.impl
import ael.ref

# The three renderers draw one renderer-neutral frame (gnoblin-render-frame). Each declares what it draws (`Draws`), and
# the backend chooses one per output through one enum (crates/gnoblin-backend/src/render/renderer.rs).

ael.Invariant("renderers_draw_the_shared_goldens") {
    category = "consistency"
    title = "Renderers draw the same goldens"
    statement = "The shared golden scenes of gnoblin-render-frame draw to the same images on the GLES, Vulkan and software renderers."
    description = "A renderer that does not draw a feature declares it in its Draws (the software renderer draws no mesh, no 3D-placed effect and no shader or program pass); the goldens hold what all three draw."
    scope = [ref.component("renderer_gles"), ref.component("renderer_vulkan"), ref.component("renderer_software"), ref.component("render_frame")]
}

ael.Invariant("undrawn_effects_are_reported") {
    category = "consistency"
    title = "Undrawn effects are reported"
    statement = "An effect the output's renderer does not list in its Draws is left out of the frame and named in the node's skipped list, and a mesh it does not draw is drawn flat and named there too; nothing is dropped silently."
    description = "Draws holds the effect kinds, the effects drawn on a 3D-placed layer, and whether meshes and GPU Views are drawn; device_draws narrows it for the device in use. A renderer that draws no GPU View draws a View on the CPU, the reference path."
    scope = [ref.component("backend"), ref.component("renderer_gles"), ref.component("renderer_vulkan"), ref.component("renderer_software")]
}

ael.Decision("renderer_enum_not_trait") {
    title = "One renderer enum, not a trait"
    statement = "The backend holds its renderer as AnyRenderer, an enum with one match per call, and render/renderer.rs is the only place that dispatches on it."
    rationale = "The three renderers share only the frame calls: GLES alone has an EGL context and scan-out buffer, Vulkan owns its device and target, and Pixman has neither. The set is closed and chosen at build time."
    rejected_alternatives = {renderer_trait = "Callers would downcast out of a Box<dyn ...> for what one renderer has, or the trait would grow methods two of the three implement as no-ops, and a new renderer would get a silent default instead of a compile error at every match."}
    description = "crates/gnoblin-backend/src/render/mod.rs, \"Why an enum and not a trait\"."
    governs = [ref.component("backend"), ref.component("renderers")]
}

impl.Bind(ref.invariant("renderers_draw_the_shared_goldens")) {
    verified_by = [
        impl.symbol("the_shared_scenes_match_their_goldens_on_gles")
        impl.symbol("the_shared_scenes_match_their_goldens_on_vulkan")
        impl.symbol("the_scenes_the_software_renderer_draws_match_the_same_goldens")
        impl.symbol("every_golden_passes_its_own_probes")
    ]
}
impl.Bind(ref.invariant("undrawn_effects_are_reported")) {
    verified_by = [
        impl.symbol("an_effect_the_renderer_cannot_draw_is_reported_skipped_by_kind")
        impl.symbol("a_filter_whose_blur_the_renderer_does_not_draw_is_named_skipped_for_the_blur")
        impl.symbol("a_shader_pass_on_the_software_renderer_is_accepted_and_listed_skipped")
    ]
}
impl.Bind(ref.component("renderer_gles")) {
    code = [impl.symbol("Gles::DRAWS", file="crates/gnoblin-render-gles/src/lib.rs")]
}
impl.Bind(ref.component("renderer_vulkan")) {
    code = [impl.symbol("Vulkan::DRAWS", file="crates/gnoblin-render-vulkan/src/lib.rs")]
}
impl.Bind(ref.component("renderer_software")) {
    code = [impl.symbol("Software::DRAWS", file="crates/gnoblin-render-software/src/lib.rs")]
}
impl.Bind(ref.component("backend")) {
    code = [impl.symbol("AnyRenderer")]
}
