import ael
import ael.impl
import ael.ref

# The guardian (gnoblin-session): one process for the login that starts, watches and stops the compositor, the services
# role, the portal backend and the front, and stops the programs plugins start, which the compositor reports and the
# guardian adopts. Plugins have no process of their own. Guardian::apply is pure: it spawns, signals, reads and writes
# nothing, and every event carries its own time.

ael.State(ref.component("guardian"), "child_state") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    phases = ["pending", "starting", "ready", "running", "stopping", "backoff", "failed", "stopped"]
    transitions = [
        ael.Transition {
            from = "pending"
            to = "starting"
            via = [ref.component("guardian").operation("apply")]
            condition = "the previous child in plan order reported ready"
        }
        ael.Transition {
            from = "pending"
            to = "running"
            via = [ref.component("guardian").operation("apply")]
            condition = "its turn in plan order came and the child has no readiness deadline"
        }
        ael.Transition {
            from = "starting"
            to = "ready"
            via = [ref.component("guardian").operation("apply")]
            condition = "the child reported ready while later children still have to start"
        }
        ael.Transition {
            from = "ready"
            to = "running"
            via = [ref.component("guardian").operation("apply")]
            condition = "the session is up"
        }
        ael.Transition {
            from = "starting"
            to = "stopping"
            via = [ref.component("guardian").operation("apply")]
            condition = "the readiness deadline passed and the child is killed"
        }
        ael.Transition {
            from = "running"
            to = "stopping"
            via = [ref.component("guardian").operation("apply")]
            condition = "the session stops, rank by rank in reverse start order"
        }
        ael.Transition {
            from = "running"
            to = "backoff"
            via = [ref.component("guardian").operation("apply")]
            condition = "a restartable child exited and has restart budget left"
        }
        ael.Transition {
            from = "backoff"
            to = "starting"
            via = [ref.component("guardian").operation("apply")]
            condition = "a caller tick reached its restart time"
        }
        ael.Transition {
            from = "backoff"
            to = "running"
            via = [ref.component("guardian").operation("apply")]
            condition = "a caller tick reached its restart time and the child has no readiness deadline"
        }
        ael.Transition {
            from = "running"
            to = "failed"
            via = [ref.component("guardian").operation("apply")]
            condition = "the child is not restartable or its budget is spent"
        }
        ael.Transition {
            from = "stopping"
            to = "stopped"
            via = [ref.component("guardian").operation("apply")]
            condition = "the exit the guardian asked for, or a kill after the grace period"
        }
        ael.Transition {
            from = "starting"
            to = "backoff"
            via = [ref.component("guardian").operation("apply")]
            condition = "a restartable child crashed before it reported ready"
        }
        ael.Transition {
            from = "starting"
            to = "failed"
            via = [ref.component("guardian").operation("apply")]
            condition = "a child that is not restartable, or has no budget left, exited before it reported ready"
        }
        ael.Transition {
            from = "starting"
            to = "stopped"
            via = [ref.component("guardian").operation("apply")]
            condition = "the compositor exited before it reported ready; the session ends"
        }
        ael.Transition {
            from = "stopping"
            to = "backoff"
            via = [ref.component("guardian").operation("apply")]
            condition = "a child killed for missing its readiness deadline exited; its exit is the failure the deadline detected"
        }
        ael.Transition {
            from = "stopping"
            to = "failed"
            via = [ref.component("guardian").operation("apply")]
            condition = "the same exit with no restart budget left"
        }
        ael.Transition {
            from = "running"
            to = "stopped"
            via = [ref.component("guardian").operation("apply")]
            condition = "the compositor exited; it ends the session and is never restarted"
        }
        ael.Transition {
            from = "backoff"
            to = "stopped"
            via = [ref.component("guardian").operation("apply")]
            condition = "the session stops while the child waits to restart"
        }
    ]
    title = "Child state"
    statement = "Where each supervised child is; a process of the child may exist only while it is starting, ready, running or stopping."
    description = "Pending and stopped exist so a child not spawned yet is not reported as running and a requested stop is never counted as a crash. ChildState::is_live counts only starting, ready and running, so a stopping child's process is not counted live."
    preserves = [ref.invariant("one_instance_per_child"), ref.invariant("restarts_are_bounded")]
}

ael.Operation(ref.component("guardian"), "apply") {
    title = "Apply a supervision event"
    statement = "Guardian::apply turns one timed event into the effects the supervisor performs, so one event sequence always gives one effect sequence."
    reads = [ref.component("guardian").state("child_state")]
    writes = [ref.component("guardian").state("child_state")]
    effects = {forbids = ["io", "blocking"]}
    preserves = [
        ref.invariant("compositor_exit_ends_the_session")
        ref.invariant("one_instance_per_child")
        ref.invariant("restarts_are_bounded")
        ref.invariant("restartable_children_never_end_the_session")
        ref.invariant("nothing_runs_forever")
        ref.invariant("children_start_with_the_display")
    ]
}

ael.Invariant("compositor_exit_ends_the_session") {
    category = "safety"
    title = "The compositor is never restarted"
    statement = "The compositor's exit ends the session, and the guardian then stops every other child in reverse start order, so nothing is left talking to a dead server."
    scope = [ref.component("guardian")]
}

ael.Invariant("one_instance_per_child") {
    category = "safety"
    title = "One instance per child"
    statement = "A child is spawned only from pending or backoff and every spawn raises its generation, so an exit or ready report from an earlier instance is ignored."
    scope = [ref.component("guardian")]
}

ael.Invariant("restarts_are_bounded") {
    category = "liveness"
    title = "Restarts are bounded"
    statement = "The services role and the portal backend restart on a saturating back-off; a child that spends its budget fails once, is reported degraded and is never spawned again."
    description = "A child that stays up for the stable period gets its budget back. The front and the programs plugins start are never restarted: the session manager owns front retries, and a program that dies is not the session's to raise."
    scope = [ref.component("guardian")]
}

ael.Invariant("restartable_children_never_end_the_session") {
    category = "liveness"
    title = "Restartable children never end it"
    statement = "Only the compositor or an unusable start ends the session; a services, portal, front or plugin-program failure degrades it and leaves every working child alone."
    scope = [ref.component("guardian")]
}

ael.Invariant("nothing_runs_forever") {
    category = "liveness"
    title = "Nothing runs forever"
    statement = "A child that misses its readiness deadline or ignores the shutdown grace period is killed, and a kill the caller never reports does not hold the session open."
    scope = [ref.component("guardian")]
}

ael.Invariant("children_start_with_the_display") {
    category = "consistency"
    title = "Children start with the display"
    statement = "Children start one at a time in plan order, and a compositor that is not ready or publishes no display environment ends the session before any later child starts."
    description = "After repeated failed starts the guardian requests safe mode, and a rejected configuration keeps the last good revision."
    scope = [ref.component("guardian")]
}

ael.Flow("compositor_crash") {
    mode = "recovery"
    recovers = [ref.component("guardian").state("child_state")]
    trigger = "The compositor process exits while the session runs"
    steps = [
        ref.component("guardian").operation("apply")
        "Stop the programs plugins started and the front, then the portal backend and the services role, one rank at a time"
        "Kill any child that ignores the grace period, then end the session"
    ]
    title = "Compositor crash"
    statement = "A compositor exit is never answered with a restart: every other child stops in reverse start order and the session ends."
    preserves = [ref.invariant("compositor_exit_ends_the_session"), ref.invariant("nothing_runs_forever")]
}

impl.Bind(ref.component("guardian").state("child_state")) {
    code = [impl.symbol("ChildState")]
}
impl.Bind(ref.component("guardian").operation("apply")) {
    code = [impl.symbol("Guardian::apply", file="crates/gnoblin-session/src/guardian.rs")]
    verified_by = [impl.symbol("invariants_hold_over_random_sequences", file="crates/gnoblin-session/src/model.rs")]
}
impl.Bind(ref.invariant("compositor_exit_ends_the_session")) {
    verified_by = [impl.symbol("a_compositor_crash_stops_every_other_child"), impl.symbol("dependants_stop_before_the_compositor")]
}
impl.Bind(ref.invariant("one_instance_per_child")) {
    verified_by = [impl.symbol("a_stale_exit_does_not_restart_a_healthy_child"), impl.symbol("events_after_the_session_ended_change_nothing")]
}
impl.Bind(ref.invariant("restarts_are_bounded")) {
    verified_by = [
        impl.symbol("a_crash_looping_child_stops_and_degrades_the_session")
        impl.symbol("backoff_saturates_instead_of_overflowing")
        impl.symbol("a_stable_child_gets_its_restart_budget_back")
    ]
}
impl.Bind(ref.invariant("restartable_children_never_end_the_session")) {
    verified_by = [impl.symbol("a_services_crash_does_not_end_the_session"), impl.symbol("a_failed_plugin_program_does_not_end_the_session")]
}
impl.Bind(ref.invariant("nothing_runs_forever")) {
    verified_by = [
        impl.symbol("an_unready_child_is_killed_at_its_deadline")
        impl.symbol("a_child_that_ignores_the_graceful_signal_is_killed")
        impl.symbol("an_unreaped_kill_does_not_hold_the_session")
    ]
}
impl.Bind(ref.invariant("children_start_with_the_display")) {
    verified_by = [
        impl.symbol("the_compositor_display_environment_reaches_later_children")
        impl.symbol("a_compositor_without_a_display_environment_ends_the_session")
        impl.symbol("an_unready_compositor_ends_the_session")
        impl.symbol("safe_mode_is_requested_after_the_configured_failed_starts")
        impl.symbol("a_rejected_configuration_keeps_the_last_good_revision")
    ]
}
