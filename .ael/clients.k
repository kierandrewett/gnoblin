import ael
import ael.impl
import ael.ref

# What an ordinary Wayland client cannot do to the compositor: see a global its role does not allow, make the
# compositor allocate past a limit, or make a capture write outside its buffer.

ael.Invariant("globals_are_decided_per_client") {
    category = "security"
    title = "Globals are decided per client"
    statement = "A connection's role is recorded when it is accepted, and a sandboxed or view-role connection is never advertised, and cannot bind, a global outside its list."
    description = "A sandboxed connection (wp_security_context_v1) sees the fail-closed APP_PROFILE_ALLOW list by interface name and never more than the connection that created its context; a new protocol stays hidden from sandboxes until it is added on purpose. A protocol the protocols section turns off is advertised to nobody. A role record is dropped with its connection."
    scope = [ref.component("protocol_api"), ref.component("wayland_engine")]
}

ael.Invariant("client_buffers_are_bounded") {
    category = "security"
    title = "Client buffers are bounded"
    statement = "A buffer of more than 16384 pixels on an edge or 2^27 pixels is refused at the request with the protocol's error, before anything is mapped or imported."
    description = "wl_shm_pool.create_buffer is refused invalid_stride and a dmabuf invalid_dimensions."
    scope = [ref.component("wayland_engine")]
}

ael.Invariant("clients_hold_only_their_share") {
    category = "security"
    title = "Clients hold only their share"
    statement = "A client past its surface or buffer-byte limit, or a buffer the session budget cannot hold, is ended with no_memory and the session goes on; what a client held is given back when it leaves."
    description = "The memory ledger admits wl_compositor.create_surface and wl_shm_pool.create_buffer first, records the charge only after Smithay made the object, and gives it back when the object is destroyed."
    scope = [ref.component("wayland_engine")]
}

ael.Invariant("capture_writes_stay_in_the_buffer") {
    category = "security"
    title = "Capture writes stay in the buffer"
    statement = "A capture into a client's wl_shm buffer uses the buffer's own stride, checks the mapping's length before a slice exists, and gives an xrgb8888 buffer opaque alpha."
    description = "This module is the one place gnoblin-render-frame reads a client's pool through unsafe. The module docs cite tests for out-of-buffer clipping and unsupported-format refusal that do not exist; neither behaviour has a test of its own."
    scope = [ref.component("render_frame")]
}

ael.Operation(ref.component("wayland_engine"), "screen_request") {
    title = "Screen a client request"
    statement = "request_guard::screen applies the protocol rules Smithay cannot be given before Smithay handles a request, and posts the protocol error for one it refuses."
    preserves = [ref.invariant("client_buffers_are_bounded"), ref.invariant("clients_hold_only_their_share")]
}

ael.Operation(ref.component("protocol_api"), "allows") {
    title = "Decide a global for a client"
    statement = "AccessPolicy::allows answers whether one connection may see and bind one global, from the role recorded when the connection was accepted."
    effects = {forbids = ["io", "blocking"]}
    preserves = [ref.invariant("globals_are_decided_per_client")]
}

impl.Bind(ref.invariant("globals_are_decided_per_client")) {
    verified_by = [
        impl.symbol("a_sandboxed_client_sees_no_privileged_global")
        impl.symbol("the_sandbox_list_names_no_privileged_global")
        impl.symbol("a_sandbox_never_sees_more_than_its_creator")
        impl.symbol("a_view_role_client_sees_only_the_capture_globals")
        impl.symbol("a_view_role_client_cannot_bind_a_hidden_global_by_name")
    ]
}
impl.Bind(ref.invariant("client_buffers_are_bounded")) {
    verified_by = [impl.symbol("the_largest_buffer_is_accepted_and_one_pixel_more_is_not"), impl.symbol("an_shm_buffer_past_the_limit_is_a_protocol_error")]
}
impl.Bind(ref.invariant("clients_hold_only_their_share")) {
    verified_by = [
        impl.symbol("a_client_past_its_buffer_limit_is_ended_with_no_memory_and_the_session_goes_on")
        impl.symbol("a_client_with_thousands_of_surfaces_is_ended_at_the_default_surface_limit")
        impl.symbol("a_client_that_disconnects_under_pressure_gives_everything_back")
        impl.symbol("after_churn_the_accounts_sum_to_the_aggregate")
    ]
}
impl.Bind(ref.invariant("capture_writes_stay_in_the_buffer")) {
    verified_by = [
        impl.symbol("the_last_byte_is_the_end_of_the_last_row_and_not_of_its_stride")
        impl.symbol("a_stride_padded_buffer_is_read_from_the_right_offsets")
        impl.symbol("an_xrgb_pixel_is_read_back_opaque")
        impl.symbol("a_stride_that_cannot_hold_a_row_is_refused")
    ]
}
impl.Bind(ref.component("wayland_engine").operation("screen_request")) {
    code = [impl.symbol("screen", file="crates/gnoblin-wayland/src/request_guard.rs")]
}
impl.Bind(ref.component("protocol_api").operation("allows")) {
    code = [impl.symbol("AccessPolicy::allows", file="crates/protocols/api/src/access.rs")]
}
