import ael
import ael.impl
import ael.ref

# Guarantees in the files that change most (gnoblin-wayland's state and window requests, the backend's composer, the
# compositor's IPC server) that a change can break while the code still compiles and most tests still pass.

ael.Invariant("one_decider_per_window") {
    category = "consistency"
    title = "One decider per window"
    statement = "A window's requests, placement and focus go to the plugin only while the session is unlocked, a holder is attached to the tree and the window has a node; otherwise the window-manager provider decides."
    description = "State::decider is the one place that asks the question for a window. A detach hands every decision back to the provider."
    scope = [ref.component("wayland_engine")]
}

ael.Operation(ref.component("wayland_engine"), "route_window_request") {
    title = "Route a window request"
    statement = "State::window_request hands a request to whoever State::decider names: an event on the window's node for the plugin, or the provider directly."
    preserves = [ref.invariant("one_decider_per_window")]
}

ael.Invariant("frame_values_never_reach_the_tree") {
    category = "consistency"
    title = "Frame values stay out of the tree"
    statement = "A mesh a frame hook sets is drawn from that frame until the first frame its hooks stop setting it, and is never published to the tree."
    description = "The plugin's mirror keeps the mesh a transaction last set, so a hook that stops (turned off, reloaded or crashed) leaves nothing behind. The writes of a hook that panicked are forgotten before they reach the scene."
    scope = [ref.component("backend"), ref.component("wayland_engine")]
}

ael.Operation(ref.component("backend"), "apply_frame_values") {
    title = "Apply frame values"
    statement = "Composer::apply_frame_values puts the meshes every hook of an output wrote into the scene, with their damage, for the frame being composed."
    effects = {forbids = ["io"]}
    preserves = [ref.invariant("frame_values_never_reach_the_tree")]
}

ael.Invariant("ipc_peers_fail_alone") {
    category = "liveness"
    title = "IPC peers fail alone"
    statement = "Each IPC connection has its own reader thread, so a peer that dies, stays silent or sends a malformed frame never stops the compositor or another client."
    description = "The dispatcher is the one owner of the object graph on the IPC thread. A malformed payload is answered with an error frame and changes nothing; the handshake's deadline ends a connection that never speaks."
    scope = [ref.component("composition_root")]
}

ael.Invariant("completion_follows_its_diff") {
    category = "consistency"
    title = "A completion follows its diff"
    statement = "The dispatcher publishes the snapshot the session loop published before it completes an operation, so a client that waits for the completion reads the new value."
    scope = [ref.component("composition_root")]
}

ael.Invariant("session_objects_publish_whole_and_real_changes") {
    category = "consistency"
    title = "Session objects publish whole changes"
    statement = "A window or output object is created with every property the schema declares, only real changes become observations, and a window that leaves the snapshot is closed once and its identity never reused."
    description = "A publication of a property the schema does not declare is refused by the graph, and the session object carries the IPC version this process serves."
    scope = [ref.component("composition_root")]
}

impl.Bind(ref.invariant("session_objects_publish_whole_and_real_changes")) {
    verified_by = [
        impl.symbol("a_new_window_carries_every_declared_property")
        impl.symbol("an_output_carries_every_declared_property")
        impl.symbol("an_unchanged_snapshot_publishes_nothing")
        impl.symbol("a_window_that_disappears_closes_its_object_once")
        impl.symbol("the_session_object_names_the_version_this_process_serves")
    ]
}

impl.Bind(ref.invariant("one_decider_per_window")) {
    verified_by = [
        impl.symbol("a_request_goes_to_the_plugin_only_while_it_holds_the_tree_unlocked_and_the_window_has_a_node")
        impl.symbol("a_holder_decides_in_a_session_with_no_provider_and_the_provider_decides_again_on_detach")
    ]
}
impl.Bind(ref.component("wayland_engine").operation("route_window_request")) {
    code = [
        impl.symbol("State::window_request", file="crates/gnoblin-wayland/src/window_request.rs")
        impl.symbol("State::decider", file="crates/gnoblin-wayland/src/window_request.rs")
    ]
}
impl.Bind(ref.invariant("frame_values_never_reach_the_tree")) {
    verified_by = [
        impl.symbol("a_mesh_a_frame_hook_sets_is_drawn_in_the_same_frame")
        impl.symbol("a_frame_value_lasts_while_the_hooks_set_it")
        impl.symbol("a_mesh_the_tree_sets_meanwhile_shows_when_the_frame_value_ends")
        impl.symbol("the_writes_of_a_hook_that_panicked_are_forgotten")
    ]
}
impl.Bind(ref.component("backend").operation("apply_frame_values")) {
    code = [impl.symbol("Composer::apply_frame_values", file="crates/gnoblin-backend/src/render/compose/frame_values.rs")]
}
impl.Bind(ref.invariant("ipc_peers_fail_alone")) {
    verified_by = [
        impl.symbol("an_ipc_peer_that_dies_does_not_stop_the_compositor")
        impl.symbol("a_silent_peer_does_not_block_the_session")
        impl.symbol("a_malformed_frame_is_refused_and_the_connection_survives")
    ]
}
impl.Bind(ref.invariant("completion_follows_its_diff")) {
    verified_by = [impl.symbol("focus_completes_after_the_diff_it_caused")]
}
impl.Bind(ref.invariant("owner_members_need_the_owner_connection")) {
    verified_by = [impl.symbol("slots_and_the_request_exchange_are_gated_on_the_owner_connection")]
}
