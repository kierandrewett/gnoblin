import ael
import ael.ref

# Choices whose reasons, and the alternative each rules out, are written in the code (xtask/src/deps.rs and the crate
# docs named in each description).

ael.Decision("engine_hubs") {
    title = "Three engine hubs"
    statement = "Mechanism crates may name the scene, the render frame and the input policy, and reach every other engine crate only through gnoblin-backend."
    rationale = "A frame is the scene's paint order and damage, and the order a key is offered in is a rule, so each needs one home every engine crate can name; each hub names no engine crate above it, so the edge cannot pull the mechanism in."
    rejected_alternatives = {
        frame_without_the_scene = "A frame description that could not name the scene would duplicate the scene graph or drop its damage."
        input_order_per_engine = "A protocol engine that restated the delivery order would be a second answer to whether a binding beats a client."
    }
    description = "xtask/src/deps.rs, HUB_SCENE, HUB_FRAME and HUB_INPUT."
    governs = [ref.component("scene"), ref.component("render_frame"), ref.component("input_policy"), ref.constraint("engine_isolation")]
}

ael.Decision("output_policy_in_foundation") {
    title = "Output policy is a foundation crate"
    statement = "gnoblin-output holds no Smithay, DRM, udev or Wayland type and sits in the foundation, not in the mechanism layer."
    rationale = "An output arrives as a descriptor and a configuration becomes a layout of rectangles, so the Wayland engine can lay out outputs without an edge to another engine crate."
    rejected_alternatives = {output_in_the_mechanism = "Filing it with the backends would make the Wayland engine's output layout an engine-to-engine edge, which engine_isolation forbids."}
    description = "xtask/src/deps.rs, the FOUNDATION list."
    governs = [ref.component("desktop_policy"), ref.constraint("foundation_purity")]
}

ael.Decision("eis_in_its_own_crate") {
    title = "The EIS server is its own crate"
    statement = "The libei server lives in gnoblin-input-eis, and gnoblin-wayland provides only an InputSink that accepts events as a backend delivers them."
    rationale = "Remote desktop and the test harness inject input through one path, so a grab, a binding or the lock's input gate cannot behave differently for either."
    rejected_alternatives = {eis_in_the_wayland_engine = "The wiring would be an engine-to-engine edge from gnoblin-wayland, which cargo xtask deps refuses."}
    description = "crates/gnoblin-input-eis/src/lib.rs."
    governs = [ref.component("input_eis")]
}

ael.Decision("devkit_own_workspace") {
    title = "The devkit is its own workspace"
    statement = "crates/gnoblin-devkit is a Cargo workspace of its own that the root workspace excludes, and cargo xtask deps reads it beside the root."
    rationale = "Its window stack enables features such as wayland-backend's client_system that must not be unified into the session's crates."
    rejected_alternatives = {devkit_as_root_member = "As a member of the root workspace its window stack's features would be unified into every session crate."}
    description = "xtask/src/deps.rs, DEVKIT_WORKSPACE."
    governs = [ref.component("devkit"), ref.constraint("devkit_isolation")]
}

ael.Decision("std_through_provider_register") {
    title = "Std reaches the core by provider_register"
    statement = "Std registers its providers through the core's C ABI at run time, and no crate of the core links a std crate; the core's build reads only gnoblin-std-abi's declarations, through gnoblin-sdkgen, as data."
    rationale = "The core is then the same bytes whether libgnoblin-std is installed or not, and a session with no provider runs the core's NullWm and no-ui answers."
    description = "xtask/src/deps.rs, CORE_ROOTS and std_below_core; the justfile recipe core-only, which also checks that gnoblin-std-abi, reached through gnoblin-sdkgen, is the one std crate in the core's build graph."
    governs = [ref.constraint("std_below_core"), ref.constraint("no_built_in_fallback")]
}
