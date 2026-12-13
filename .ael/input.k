import ael
import ael.impl
import ael.ref

# Input routing (gnoblin-wayland's keyboard and seat grab), the backend's output contract, and what a reload does with
# each setting (gnoblin-config's apply table).

ael.Invariant("key_edges_stay_paired") {
    category = "consistency"
    title = "Key and button edges stay paired"
    statement = "A release goes where its press went: a bound key's two edges never reach the client, a layout change under a held key keeps its target, and a grab neither takes an earlier press's release nor leaks the release of a press it took."
    description = "Ownership is recorded by hardware key code, so a keymap change between press and release cannot orphan the release. The same rule holds for buttons, touch points and tablet tools."
    scope = [ref.component("wayland_engine"), ref.component("input_policy")]
}

ael.Invariant("one_grab_that_ends_with_its_owner") {
    category = "security"
    title = "A grab ends with its owner"
    statement = "A plugin holds at most one seat grab; it ends when the plugin detaches or its node is destroyed, and when the session locks a running grab ends and a new one is refused, unless its node belongs to the plugin's lock screen."
    description = "The password must reach the screen that checks it, and nothing else of the plugin may listen to the lock screen."
    scope = [ref.component("wayland_engine")]
}

ael.Operation(ref.component("wayland_engine"), "begin_seat_grab") {
    title = "Begin a seat grab"
    statement = "State::begin_seat_grab gives a plugin's node the keys and pointer, refusing a second grab and, while locked, any node outside the lock screen."
    preserves = [ref.invariant("one_grab_that_ends_with_its_owner"), ref.invariant("key_edges_stay_paired")]
}

ael.Invariant("backend_outputs_are_exact") {
    category = "consistency"
    title = "Backend outputs are exact"
    statement = "Rendering an output that is gone is refused UnknownOutput, a degenerate mode is refused, a resize storm delivers one event with the latest size, and damage outside the target is clipped."
    description = "Input queues belong to the backend, not an output, so queued input still reaches the host with no output connected."
    scope = [ref.component("backend")]
}

ael.Invariant("every_setting_has_an_apply_rule") {
    category = "consistency"
    title = "Every setting has an apply rule"
    statement = "Every setting the schema declares is applied live, read only when a process starts, or unused, and a reload that changes a start-only setting says so instead of looking applied."
    description = "A start-only setting is compared with the document the process read, so a setting changed and changed back is not pending. crates/gnoblin-config/reload.md carries the same table with the evidence for each row."
    scope = [ref.component("config")]
}

impl.Bind(ref.invariant("key_edges_stay_paired")) {
    verified_by = [
        impl.symbol("a_bound_key_is_consumed_and_its_release_is_not_leaked")
        impl.symbol("a_keymap_change_under_a_held_key_keeps_its_target")
        impl.symbol("a_grab_does_not_take_the_release_of_a_key_that_was_already_down")
        impl.symbol("a_button_the_grab_took_is_released_to_nobody_when_the_grab_has_ended")
    ]
}
impl.Bind(ref.invariant("one_grab_that_ends_with_its_owner")) {
    verified_by = [
        impl.symbol("a_plugin_that_detaches_gives_the_grab_back")
        impl.symbol("a_grab_ends_with_its_node")
        impl.symbol("a_grab_is_refused_while_locked_and_ends_when_the_session_locks")
    ]
}
impl.Bind(ref.component("wayland_engine").operation("begin_seat_grab")) {
    code = [impl.symbol("State::begin_seat_grab", file="crates/gnoblin-wayland/src/seat_grab.rs")]
}
impl.Bind(ref.invariant("backend_outputs_are_exact")) {
    verified_by = [
        impl.symbol("rendering_an_unknown_output_is_refused")
        impl.symbol("a_resize_storm_delivers_one_event_with_the_latest_size")
        impl.symbol("a_degenerate_mode_is_refused", file="crates/gnoblin-backend/src/headless.rs")
        impl.symbol("damage_outside_the_target_is_clipped")
        impl.symbol("queued_input_reaches_the_host_with_no_output_connected")
    ]
}
impl.Bind(ref.invariant("every_setting_has_an_apply_rule")) {
    verified_by = [
        impl.symbol("every_declared_setting_has_a_rule_and_every_rule_names_a_declared_setting")
        impl.symbol("a_rule_that_waits_or_does_nothing_says_why")
        impl.symbol("the_design_table_says_what_the_rules_say")
    ]
}
impl.Bind(ref.component("config")) {
    code = [impl.symbol("restart_required")]
}
