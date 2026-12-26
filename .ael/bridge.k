import ael
import ael.impl
import ael.ref

# Two process boundaries: the program-plugin bridge (crates/gnoblin-bridge-client/DESIGN.md) that serves the plugin API
# to a Python, Node or Rust program over a socket, and the compat gate (gnoblin-compat-core) every adapter call passes.

# ---------------------------------------------------------------------------------------------------------------
# Program-plugin bridge
# ---------------------------------------------------------------------------------------------------------------

ael.Interface("program_bridge") {
    mechanism = "wire"
    compatibility = "Hello carries a bridge major and minor: the host refuses another major and names both, and within one major both sides use the smaller minor. The table's ABI version is the SDK's, as for a native plugin."
    delivery = "Frames are a 4-byte little-endian length and a tagged body on one socketpair; a body over 64 MiB is a protocol error."
    title = "Program-plugin bridge"
    statement = "A program plugin reaches the plugin API and the gnoblin.model, std and services object tables over a socket on descriptor 3, so the Rust SDK runs unchanged and no copy of libgnoblin-core is loaded."
    description = "Ready must arrive within 5 s of the start or the program is killed and struck. A stop sends Stop and kills a program still running 2 s later."
    preserves = [ref.invariant("bridge_frames_are_bounded"), ref.invariant("a_program_fails_alone")]
}

ael.Invariant("bridge_frames_are_bounded") {
    category = "security"
    title = "Bridge frames are bounded"
    statement = "A frame over the limit, a forged count or nesting deeper than the limit is refused without allocating, and a malformed frame kills the program as a crash."
    scope = [ref.component("core_sdk"), ref.component("core_impl")]
}

ael.Invariant("a_program_fails_alone") {
    category = "liveness"
    title = "A program plugin fails alone"
    statement = "The plugin host thread blocks on a program at most 250 ms, for an implemented method's or a value-returning closure's answer, and an export is answered later, within 2 s; three missed deadlines within 30 s kill the program, and a hung, crashed or killed program retires its generation without stalling the compositor or another plugin."
    description = "A crashed program restarts after 1 s, 2 s, then 4 s; a third crash within 30 s marks it failed until its file or block changes. More than 16 MiB waiting to be sent to a program that stopped reading kills it. Bridge calls are served on the plugin host thread, so a stalled host thread stalls every program."
    scope = [ref.component("core_impl")]
}

ael.Invariant("programs_get_no_compositor_thread_hooks") {
    category = "safety"
    title = "Programs get no compositor-thread hooks"
    statement = "A program plugin is refused input and frame hooks, plugin protocols, providers, write stages and trackers, so no code in another process runs on the compositor thread."
    scope = [ref.component("core_impl")]
}

# ---------------------------------------------------------------------------------------------------------------
# Compat gate
# ---------------------------------------------------------------------------------------------------------------

ael.Config(ref.component("compat_core"), "capture") {
    set_at = "boot"
    values = ["off", "portal", "unmediated"]
    default = "portal"
    title = "compat.capture"
    statement = "Decides how much of the compatibility surface answers: nothing (off), reads only with capture and input through the portal (portal), or what the support matrix allows for unsandboxed same-user callers (unmediated)."
}

ael.Invariant("compat_portal_mode_only_reads") {
    category = "security"
    title = "Portal mode only reads"
    statement = "Under compat.capture portal, adapter reads answer, while state changes, capture and input injection are refused even for an unsandboxed caller."
    scope = [ref.component("compat_core")]
    when = [ael.ConfigGate { config = ref.component("compat_core").config("capture"), any_of = ["portal"] }]
}

ael.Invariant("compat_off_mode_refuses_all") {
    category = "security"
    title = "Off mode refuses everything"
    statement = "Under compat.capture off, every adapter call is refused, reads included."
    scope = [ref.component("compat_core")]
    when = [ael.ConfigGate { config = ref.component("compat_core").config("capture"), any_of = ["off"] }]
}

ael.Invariant("compat_refusals_come_first") {
    category = "security"
    title = "Compat refusals come first"
    statement = "Adapter::serve applies every refusal before an adapter sees a call: a sandboxed caller never reaches capture or input, capture is refused while the session is covered, and an undeclared or unsupported member is refused by name."
    description = "Adapter::serve is a pure function of the call and the gate, so the same inputs always answer the same way, and a refusal names the adapter, interface, member, operation and rule."
    scope = [ref.component("compat_core")]
}

ael.Operation(ref.component("compat_core"), "serve") {
    title = "Serve an adapter call"
    statement = "Adapter::serve is the only entry point a transport may use; it applies the mode, sandbox, lock and support-matrix rules, then hands an admitted call to the adapter."
    effects = {forbids = ["io", "blocking"]}
    preserves = [ref.invariant("compat_refusals_come_first"), ref.invariant("compat_portal_mode_only_reads"), ref.invariant("compat_off_mode_refuses_all")]
}

# ---------------------------------------------------------------------------------------------------------------
# Secure content in captures
# ---------------------------------------------------------------------------------------------------------------

ael.Config(ref.component("capture_policy"), "secure_treatment") {
    set_at = "boot"
    values = ["mask", "omit"]
    default = "mask"
    title = "capture.secure-treatment"
    statement = "Decides what a capture draws in place of a secure layer: its silhouette filled (mask) or nothing (omit)."
    description = "The backend's renderer is built with the treatment when the compositor starts, so a change applies at the next compositor start (crates/gnoblin-config/src/apply.rs)."
}

ael.Invariant("secure_layers_never_captured") {
    category = "security"
    title = "Secure layers are never captured"
    statement = "A window a plugin marks secure, its subsurfaces and any View of it are masked or omitted in every capture path, CPU, GPU and PNG alike."
    scope = [ref.component("capture_policy"), ref.component("wayland_engine")]
}

impl.Bind(ref.interface("program_bridge")) {
    code = [impl.symbol("connect", file="crates/gnoblin/src/__private/bridge/client.rs"), impl.symbol("MAX_FRAME")]
}
impl.Bind(ref.invariant("bridge_frames_are_bounded")) {
    verified_by = [
        impl.symbol("a_frame_over_the_limit_and_a_forged_count_are_refused_without_allocating")
        impl.symbol("nesting_deeper_than_the_limit_is_an_error_not_a_crash")
        impl.symbol("every_message_reads_back_as_it_was_written", file="crates/gnoblin/src/__private/bridge/wire.rs")
    ]
}
impl.Bind(ref.invariant("a_program_fails_alone")) {
    verified_by = [
        impl.symbol("a_hung_program_stalls_neither_the_compositor_nor_the_other_plugins")
        impl.symbol("the_registrations_of_a_program_that_was_killed_are_gone_and_it_starts_again")
        impl.symbol("a_program_that_keeps_crashing_backs_off_and_then_fails")
        impl.symbol("an_export_call_that_is_not_answered_is_a_deadline_and_is_answered_late_by_the_tick")
    ]
}
impl.Bind(ref.invariant("programs_get_no_compositor_thread_hooks")) {
    verified_by = [impl.symbol("a_program_is_refused_hooks_protocols_providers_write_stages_and_trackers")]
}
impl.Bind(ref.invariant("compat_portal_mode_only_reads")) {
    verified_by = [impl.symbol("the_default_mode_refuses_writes"), impl.symbol("portal_mode_refuses_capture_and_input_even_unsandboxed")]
}
impl.Bind(ref.invariant("compat_off_mode_refuses_all")) {
    verified_by = [impl.symbol("the_off_mode_refuses_reads_too")]
}
impl.Bind(ref.invariant("compat_refusals_come_first")) {
    verified_by = [
        impl.symbol("a_sandboxed_caller_never_reaches_capture")
        impl.symbol("a_sandboxed_caller_never_reaches_input_injection")
        impl.symbol("capture_is_refused_while_locked")
        impl.symbol("an_undeclared_member_is_refused", file="crates/compat/gnoblin-compat-core/tests/failure_modes.rs")
        impl.symbol("the_decision_function_answers_from_its_inputs_alone")
    ]
}
impl.Bind(ref.component("compat_core").operation("serve")) {
    code = [impl.symbol("Adapter::serve", file="crates/compat/gnoblin-compat-core/src/adapter.rs")]
}
impl.Bind(ref.invariant("secure_layers_never_captured")) {
    verified_by = [
        impl.symbol("a_window_the_plugin_marks_secure_is_masked_in_its_capture")
        impl.symbol("a_secure_window_masks_a_subsurface_hanging_past_it_in_a_capture_of_the_output")
        impl.symbol("a_secure_window_is_masked_in_a_gpu_capture")
        impl.symbol("a_secure_window_is_omitted_from_a_gpu_capture_when_the_treatment_says_so")
        impl.symbol("a_png_of_a_view_holds_none_of_a_secure_windows_pixels")
    ]
}
