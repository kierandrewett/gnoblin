import ael
import ael.impl
import ael.ref

# Settings whose value changes what a component guarantees. Both are read once, when the services role starts.

ael.Config(ref.component("notification_agent"), "server") {
    set_at = "boot"
    values = ["auto", "on", "off"]
    default = "auto"
    title = "notifications.server"
    statement = "Decides when Gnoblin claims org.freedesktop.Notifications: when a plugin serves (auto), at once (on), or never (off)."
    description = "Until the value is decided on the agent's own thread, the agent behaves as auto."
}

ael.Config(ref.component("services_role"), "keyring_enabled") {
    set_at = "boot"
    values = ["true", "false"]
    default = "true"
    title = "keyring.enabled"
    statement = "Decides whether the services role serves the built-in Secret Service on org.freedesktop.secrets and its store."
}

ael.Invariant("settings_come_from_the_accepted_document") {
    category = "consistency"
    title = "Settings come from the accepted config"
    statement = "The services role reads keyring.enabled and notifications.server from the configuration the compositor accepted this session, and from the last accepted file only when none arrives."
    description = "Each decision runs on its own thread, so starting the role never waits for the compositor."
    scope = [ref.component("services_role"), ref.component("notification_agent")]
}

ael.Invariant("notifications_name_waits_for_a_plugin") {
    category = "consistency"
    title = "auto waits for a plugin"
    statement = "Under notifications.server auto, the name stays free until a plugin serves, so a client cannot notify a desktop with nothing to show it."
    scope = [ref.component("notification_agent")]
    when = [ael.ConfigGate { config = ref.component("notification_agent").config("server"), any_of = ["auto"] }]
}

ael.Invariant("notifications_on_respects_another_owner") {
    category = "consistency"
    title = "on claims but never takes over"
    statement = "Under notifications.server on, the agent claims the name at once and keeps what arrives for the first plugin, but leaves a name another program holds."
    scope = [ref.component("notification_agent")]
    when = [ael.ConfigGate { config = ref.component("notification_agent").config("server"), any_of = ["on"] }]
}

ael.Invariant("notifications_off_serves_nothing") {
    category = "consistency"
    title = "off never serves"
    statement = "Under notifications.server off, the agent refuses a plugin's serve and gives back the name if it held it."
    scope = [ref.component("notification_agent")]
    when = [ael.ConfigGate { config = ref.component("notification_agent").config("server"), any_of = ["off"] }]
}

ael.Invariant("notifications_survive_a_reload") {
    category = "liveness"
    title = "Notifications survive a reload"
    statement = "One agent loop owns the open notifications, so a plugin reload keeps the name and the next generation lists what is still open."
    scope = [ref.component("notification_agent")]
}

ael.Invariant("keyring_off_takes_nothing") {
    category = "consistency"
    title = "A disabled keyring takes nothing"
    statement = "With keyring.enabled false, the services role requests no org.freedesktop.secrets name, creates no store file or directory and serves nothing."
    description = "The tests prove the decision (off from the accepted document, even on a first boot with no last accepted file). That no name is requested and no file is created when off is stated in gnoblin-services-role/src/keyring.rs but has no test of its own (issue #741)."
    scope = [ref.component("services_role")]
    when = [ael.ConfigGate { config = ref.component("services_role").config("keyring_enabled"), any_of = ["false"] }]
}

impl.Bind(ref.component("notification_agent").config("server")) {
    code = [impl.symbol("Mode", file="crates/gnoblin-service-notifications/src/agent.rs")]
}
impl.Bind(ref.component("services_role").config("keyring_enabled")) {
    code = [impl.symbol("decide", file="crates/gnoblin-services-role/src/keyring.rs")]
}
impl.Bind(ref.invariant("settings_come_from_the_accepted_document")) {
    verified_by = [
        impl.symbol("an_accepted_document_without_the_key_is_auto")
        impl.symbol("a_keyring_off_commit_saved_as_last_good_is_read_by_the_services_reader")
    ]
}
impl.Bind(ref.invariant("notifications_name_waits_for_a_plugin")) {
    verified_by = [
        impl.symbol("with_serve_never_called_the_name_stays_free_and_a_client_cannot_notify")
        impl.symbol("a_plugin_that_serves_after_the_other_daemon_left_gets_the_name")
    ]
}
impl.Bind(ref.invariant("notifications_on_respects_another_owner")) {
    verified_by = [
        impl.symbol("mode_on_claims_the_name_at_once_and_keeps_what_arrives_for_the_first_plugin")
        impl.symbol("mode_on_leaves_a_name_another_program_holds_to_it")
    ]
}
impl.Bind(ref.invariant("notifications_off_serves_nothing")) {
    verified_by = [impl.symbol("mode_off_refuses_serve_and_gives_back_a_name_it_held")]
}
impl.Bind(ref.invariant("notifications_survive_a_reload")) {
    verified_by = [impl.symbol("a_reload_keeps_the_name_and_the_next_plugin_lists_what_is_open")]
}
impl.Bind(ref.invariant("keyring_off_takes_nothing")) {
    verified_by = [
        impl.symbol("first_boot_with_the_keyring_off_in_the_accepted_document_decides_off_even_with_no_last_accepted_file")
        impl.symbol("the_built_in_keyring_follows_the_enabled_flag")
    ]
}
