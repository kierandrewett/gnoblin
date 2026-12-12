import ael
import ael.impl
import ael.ref

# Guarantees of the object model and the two optional libraries that every plugin relies on.

ael.Invariant("snapshot_then_diffs") {
    category = "consistency"
    title = "Snapshot, then every diff once"
    statement = "A subscriber gets one snapshot at revision R, then every observation published after R exactly once and in revision order; nothing is coalesced or reordered."
    description = "Property diffs and signals are the only way state leaves the graph, so a subscriber that applies what it is given always holds the graph's state."
    scope = [ref.component("desktop_policy")]
}

ael.State(ref.component("std_impl"), "generation_record") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    title = "Std generation record"
    statement = "Everything std keeps for one plugin generation lives in its record in one thread-local map, made on first touch with one shutdown hook."
    preserves = [ref.invariant("std_generation_ends_once_in_order")]
}

ael.Invariant("std_generation_ends_once_in_order") {
    category = "safety"
    title = "A std generation ends once, in order"
    statement = "A replaced or abandoned generation's record ends once, in one fixed order of retire steps, holds nothing afterwards and refuses every later call."
    scope = [ref.component("std_impl")]
}

ael.Invariant("service_reads_never_wait") {
    category = "liveness"
    title = "Service reads never wait"
    statement = "Each service client publishes one process-wide reading; a change posts each reading generation one turn, a burst is told once, and a read never waits for the client."
    description = "The reading and its client outlive every generation, so a reload subscribes the new generation to the same reading. No test covers the coalescing or the non-blocking read (issue #741); the rule is stated in crates/gnoblin-services-impl/src/backend.rs."
    scope = [ref.component("services_impl")]
}

ael.Invariant("sizes_are_whole_pixels") {
    category = "consistency"
    title = "Sizes are whole pixels"
    statement = "The tree client rounds every width or height write to the nearest whole pixel and a negative one to 0, and std rounds each edge of a layout rectangle."
    description = "A plugin works in doubles, so no setter rounds for itself; rounding each edge keeps two windows that meet meeting. Positions and non-finite numbers go as written. The validator also refuses a fractional or negative size with bad-value (whole_size in crates/gnoblin-render/src/transaction.rs), but no test drives that refusal (issue #741)."
    scope = [ref.component("tree_client"), ref.component("std_impl")]
}

impl.Bind(ref.invariant("snapshot_then_diffs")) {
    verified_by = [
        impl.symbol("random_sequences_keep_the_snapshot_then_diffs_rule")
        impl.symbol("diffs_arrive_in_revision_order", file="crates/gnoblin-model/tests/failure_modes.rs")
    ]
}
impl.Bind(ref.invariant("sizes_are_whole_pixels")) {
    verified_by = [
        impl.symbol("a_size_is_written_in_whole_pixels_rounded_to_the_nearest")
        impl.symbol("only_a_size_is_rounded_a_position_and_a_non_finite_number_go_as_written")
        impl.symbol("whole_pixels_rounds_each_edge_and_keeps_a_size_at_zero_or_more")
        impl.symbol("width_and_height_tween_in_whole_pixels")
    ]
}
impl.Bind(ref.component("std_impl").state("generation_record")) {
    code = [impl.symbol("GenerationRecord::end", file="crates/gnoblin-std-impl/src/generation/mod.rs")]
}
impl.Bind(ref.invariant("std_generation_ends_once_in_order")) {
    verified_by = [
        impl.symbol("a_replaced_generation_retires_in_the_seven_steps_in_order")
        impl.symbol("a_generation_retires_once_and_is_refused_after")
        impl.symbol("a_retired_generation_s_record_and_objects_hold_nothing")
        impl.symbol("an_abandoned_generation_s_record_holds_nothing_either")
    ]
}
impl.Bind(ref.component("services_impl")) {
    code = [impl.symbol("ServiceReading")]
}
