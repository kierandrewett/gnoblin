import ael
import ael.impl
import ael.ref

# Trust and privacy boundaries: the session lock, the capture embargo, activation and consent, input injection,
# polkit authentication and the owner connection of the IPC. Each crate lists its failure modes with the test that
# covers each one; the invariants below bind the tests that prove the guarantee a careless edit could break.

# ---------------------------------------------------------------------------------------------------------------
# Session lock (gnoblin-lock): the policy of ext-session-lock-v1
# ---------------------------------------------------------------------------------------------------------------

ael.State(ref.component("session_lock"), "lock_state") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    phases = ["unlocked", "locking", "locked", "unlocking", "cover_failed"]
    transitions = [
        ael.Transition {
            from = "unlocked"
            to = "locking"
            via = [ref.component("session_lock").operation("apply")]
            condition = "a locker requests the lock and the cover is raised"
        }
        ael.Transition {
            from = "unlocked"
            to = "cover_failed"
            via = [ref.component("session_lock").operation("apply")]
            condition = "a lock is requested with no output, so no frame could ever prove it"
        }
        ael.Transition {
            from = "locking"
            to = "locked"
            via = [ref.component("session_lock").operation("apply")]
            condition = "every output presented a frame newer than the barrier"
        }
        ael.Transition {
            from = "locked"
            to = "unlocking"
            via = [ref.component("session_lock").operation("apply")]
            condition = "the owner unlocks after it was told locked"
        }
        ael.Transition {
            from = "unlocking"
            to = "unlocked"
            via = [ref.component("session_lock").operation("apply")]
            condition = "the reveal completes"
        }
        ael.Transition {
            from = "locking"
            to = "cover_failed"
            via = [ref.component("session_lock").operation("apply")]
            condition = "the locker crashes or abandons, no frame can be produced, or no output exists"
        }
        ael.Transition {
            from = "locked"
            to = "cover_failed"
            via = [ref.component("session_lock").operation("apply")]
            condition = "the locker crashes or every output goes"
        }
        ael.Transition {
            from = "locked"
            to = "locking"
            via = [ref.component("session_lock").operation("apply")]
            condition = "the output set changes, so every output must present a fresh cover again"
        }
        ael.Transition {
            from = "cover_failed"
            to = "locking"
            via = [ref.component("session_lock").operation("apply")]
            condition = "a replacement locker takes over and must present a fresh cover"
        }
    ]
    title = "Lock state"
    statement = "Unlocked, locking, locked, unlocking or cover-failed; every state but unlocked covers the session and keeps the embargo."
    description = "The covering states are exactly what ScreenSaver.GetActive reports as true."
    preserves = [ref.invariant("lock_is_proven_on_every_output"), ref.invariant("lock_failures_keep_the_cover"), ref.invariant("only_the_owner_unlocks")]
}

ael.Operation(ref.component("session_lock"), "apply") {
    title = "Apply a lock event"
    statement = "Lock::apply takes one event from the Wayland engine and returns the effects the compositor performs, in the order they must happen."
    reads = [ref.component("session_lock").state("lock_state")]
    writes = [ref.component("session_lock").state("lock_state")]
    effects = {forbids = ["io", "blocking"]}
    description = "The crate has no Smithay type, seat, protocol object or clock, so every decision replays in a test."
    preserves = [ref.invariant("lock_is_proven_on_every_output"), ref.invariant("lock_failures_keep_the_cover"), ref.invariant("only_the_owner_unlocks")]
}

ael.Operation(ref.component("session_lock"), "gate") {
    title = "Gate input and the selection"
    statement = "Lock::gate_input and Lock::gate_clipboard decide from the lock state alone whether a subject's input, selection or drag is delivered or consumed."
    reads = [ref.component("session_lock").state("lock_state")]
    effects = {forbids = ["io", "blocking"]}
    preserves = [ref.invariant("covered_input_reaches_only_the_owner")]
}

ael.Invariant("lock_is_proven_on_every_output") {
    category = "security"
    title = "Locked means proven everywhere"
    statement = "Nothing is locked until a frame newer than the current barrier reached every output, so a frame queued before the cover proves nothing."
    description = "An output change while locked returns the lock to locking, which withholds remote input and capture until the new layout is proven; the owner's mapped surface still takes local input. A lock with no output fails closed."
    scope = [ref.component("session_lock")]
}

ael.Invariant("covered_input_reaches_only_the_owner") {
    category = "security"
    title = "Covered input reaches only the locker"
    statement = "While covered, only the owner's mapped lock surface receives input, clipboard or drag, and a miss is consumed rather than reaching a covered client."
    description = "Remote input waits until the lock scene is presented; it is never delivered during the transition or in cover-failed."
    scope = [ref.component("session_lock")]
}

ael.Invariant("lock_failures_keep_the_cover") {
    category = "security"
    title = "Lock failures keep the cover"
    statement = "A locker crash or abandon, a frame that cannot be produced or an empty output layout ends in cover-failed, never in unlocked."
    description = "A reload that withdraws the protocol changes no state: the current state and its cover stay until the owner unlocks or dies."
    scope = [ref.component("session_lock")]
}

ael.Invariant("only_the_owner_unlocks") {
    category = "security"
    title = "Only the owner unlocks"
    statement = "Only the lock's owner unlocks, and only after it was told locked; a stray reveal completion unlocks nothing and a replacement locker must present a fresh cover."
    scope = [ref.component("session_lock")]
}

# ---------------------------------------------------------------------------------------------------------------
# Capture (gnoblin-capture): the table every pixel-reading path asks first
# ---------------------------------------------------------------------------------------------------------------

ael.Operation(ref.component("capture_policy"), "request") {
    title = "Request a capture claim"
    statement = "Table::request hands a protocol handler or the PipeWire producer a claim; no path copies pixels without one."
}

ael.Operation(ref.component("capture_policy"), "capture") {
    title = "Resolve a capture"
    statement = "Table::capture applies every rule to a claim, the lock's answer included, before any pixel is read."
    post = ["Opening a session is not consent: a stream with no grant is refused at every frame while the lock is up."]
    effects = {forbids = ["io", "blocking"]}
    errors = {Locked = "The lock's answer forbids this frame; the session is stopped (Stop::Embargoed), not paused, so releasing the lock never resumes it."}
    preserves = [ref.invariant("capture_embargo_is_asked_every_frame")]
}

ael.Invariant("capture_embargo_is_asked_every_frame") {
    category = "security"
    title = "The embargo is asked every frame"
    statement = "The capture table asks the lock at every frame, so a session opened before the lock is refused at its next frame and stopped for good."
    description = "Only a portal-granted stream may continue through a lock, and then it shows the lock scene, never the desktop underneath. Secure content is never drawn into any capture."
    scope = [ref.component("capture_policy"), ref.component("session_lock")]
}

# ---------------------------------------------------------------------------------------------------------------
# Activation and consent (gnoblin-authority), input injection (gnoblin-input-eis)
# ---------------------------------------------------------------------------------------------------------------

ael.Invariant("focus_needs_a_leader_and_a_token") {
    category = "security"
    title = "Focus needs a leader and a token"
    statement = "Activation needs both a session leader read with SO_PEERCRED and a launch token this session issued; an app id or a bare process id never grants focus."
    description = "A token is accepted once and expires on the caller's tick, and a covered session refuses every activation."
    scope = [ref.component("authority")]
}

ael.Invariant("grants_need_consent") {
    category = "security"
    title = "Grants need the user's consent"
    statement = "A capture or input grant exists only after the portal.ui provider's user answered yes; with no provider, a pending prompt or a refusal, nothing is granted."
    description = "An unanswered prompt expires closed, a grant ends with its requester and stops while the session is locked, and only the provider may answer."
    scope = [ref.component("authority"), ref.component("input_eis")]
}

ael.Invariant("injection_is_limited_to_the_grant") {
    category = "security"
    title = "Injection is limited to the grant"
    statement = "An EIS session starts with no capabilities, the seat advertises only what the grant covers, and a bind beyond the grant creates no device."
    scope = [ref.component("input_eis")]
}

ael.Operation(ref.component("authority"), "apply") {
    title = "Apply an authority event"
    statement = "Authority::apply decides activation and consent from the compositor's events and ticks, so every decision replays exactly."
    effects = {forbids = ["io", "blocking"]}
    preserves = [ref.invariant("focus_needs_a_leader_and_a_token"), ref.invariant("grants_need_consent")]
}

# ---------------------------------------------------------------------------------------------------------------
# polkit and the IPC owner connection
# ---------------------------------------------------------------------------------------------------------------

ael.Invariant("only_the_helper_authenticates") {
    category = "security"
    title = "Only polkit's helper authenticates"
    statement = "Only the setuid helper's own SUCCESS line means the user authenticated; nothing that draws a prompt or runs a script checks a password."
    description = "The password is written only to the helper's standard input as SecretText and is never formatted, logged or kept; observers never see the cookie."
    scope = [ref.component("polkit_auth")]
}

ael.Invariant("owner_members_need_the_owner_connection") {
    category = "security"
    title = "Owner members need the owner"
    statement = "A connection is the owner only if the guardian handed it over or its SO_PEERCRED uid is the compositor's; every other connection is refused owner members with denied."
    description = "A handover naming a role this build does not know is dropped with a warning. There are no per-role capability sets: the owner predicate is the only gate."
    scope = [ref.component("composition_root")]
}

impl.Bind(ref.component("session_lock").state("lock_state")) {
    code = [impl.symbol("State", file="crates/gnoblin-lock/src/state.rs")]
}
impl.Bind(ref.component("session_lock").operation("apply")) {
    code = [impl.symbol("Lock::apply", file="crates/gnoblin-lock/src/lock.rs")]
}
impl.Bind(ref.component("session_lock").operation("gate")) {
    code = [
        impl.symbol("Lock::gate_input", file="crates/gnoblin-lock/src/lock.rs")
        impl.symbol("Lock::gate_clipboard", file="crates/gnoblin-lock/src/lock.rs")
    ]
}
impl.Bind(ref.invariant("lock_is_proven_on_every_output")) {
    verified_by = [
        impl.symbol("stale_presentation_never_proves_the_cover")
        impl.symbol("removing_every_output_never_reaches_locked")
        impl.symbol("hotplug_while_locked_withholds_input_until_reproven")
        impl.symbol("locking_without_outputs_fails_closed")
    ]
}
impl.Bind(ref.invariant("covered_input_reaches_only_the_owner")) {
    verified_by = [
        impl.symbol("input_for_a_covered_client_is_consumed")
        impl.symbol("an_unmapped_lock_surface_receives_no_input", file="crates/gnoblin-lock/src/tests.rs")
        impl.symbol("clipboard_belongs_to_the_owner_only")
        impl.symbol("remote_input_waits_for_the_presented_scene")
    ]
}
impl.Bind(ref.invariant("lock_failures_keep_the_cover")) {
    verified_by = [
        impl.symbol("cover_failure_keeps_the_cover")
        impl.symbol("locker_crash_while_locked_keeps_the_cover")
        impl.symbol("disabling_the_protocol_keeps_the_cover")
    ]
}
impl.Bind(ref.invariant("only_the_owner_unlocks")) {
    verified_by = [
        impl.symbol("only_the_owner_unlocks")
        impl.symbol("unlock_before_locked_is_refused")
        impl.symbol("takeover_requires_a_fresh_cover")
    ]
}
impl.Bind(ref.component("capture_policy").operation("request")) {
    code = [impl.symbol("Table::request", file="crates/gnoblin-capture/src/table.rs")]
}
impl.Bind(ref.component("capture_policy").operation("capture")) {
    code = [impl.symbol("Table::capture", file="crates/gnoblin-capture/src/table.rs")]
}
impl.Bind(ref.invariant("capture_embargo_is_asked_every_frame")) {
    verified_by = [
        impl.symbol("capture_during_locking_is_refused")
        impl.symbol("granted_stream_sees_only_the_lock_scene")
        impl.symbol("a_frame_after_the_lock_is_refused_and_stops_the_session")
        impl.symbol("a_session_opened_under_the_lock_never_copies_a_frame")
        impl.symbol("no_session_copies_the_desktop_while_the_lock_is_not_released")
    ]
}
impl.Bind(ref.component("authority").operation("apply")) {
    code = [impl.symbol("Authority::apply", file="crates/gnoblin-authority/src/authority.rs")]
}
impl.Bind(ref.invariant("focus_needs_a_leader_and_a_token")) {
    verified_by = [
        impl.symbol("a_token_is_accepted_once")
        impl.symbol("an_app_id_never_grants_focus")
        impl.symbol("a_session_leader_alone_never_grants_focus")
        impl.symbol("an_expired_token_is_refused")
        impl.symbol("a_covered_session_refuses_activation")
    ]
}
impl.Bind(ref.invariant("grants_need_consent")) {
    verified_by = [
        impl.symbol("capture_fails_closed_without_a_portal_ui_provider")
        impl.symbol("consent_pending_grants_nothing")
        impl.symbol("a_refused_consent_stays_refused")
        impl.symbol("only_the_provider_answers")
        impl.symbol("a_grant_ends_with_its_requester")
        impl.symbol("an_unanswered_prompt_expires_closed")
        impl.symbol("a_connection_that_is_not_the_owner_cannot_assert_the_users_consent")
    ]
}
impl.Bind(ref.invariant("injection_is_limited_to_the_grant")) {
    verified_by = [impl.symbol("a_bind_beyond_the_grant_creates_no_device"), impl.symbol("a_granted_capability_alone_creates_its_device")]
}
impl.Bind(ref.invariant("only_the_helper_authenticates")) {
    verified_by = [impl.symbol("only_the_exact_success_line_is_a_success"), impl.symbol("an_observer_never_sees_the_cookie"), impl.symbol("debug_leaves_the_cookie_out")]
}
impl.Bind(ref.invariant("owner_members_need_the_owner_connection")) {
    verified_by = [
        impl.symbol("the_owner_is_the_uid_the_compositor_runs_as")
        impl.symbol("the_owner_connection_is_served_the_privileged_members")
        impl.symbol("a_connection_that_is_not_the_owner_can_neither_observe_nor_lock")
        impl.symbol("a_connection_that_is_not_the_owner_cannot_kill_a_window_through_the_tree")
    ]
}
