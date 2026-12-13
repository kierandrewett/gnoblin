import ael
import ael.impl
import ael.ref

# Dependency rules of `cargo xtask deps` (xtask/src/deps.rs). CI checks them over the Cargo graph, build dependencies
# included; whether a rule also checks development dependencies is stated in its doc comment there: the rules that guard
# what ships (engine, std, services, impl, sdk, launcher, protocol) exempt them, most of the others count them. The
# `forbids` in system.k cite these constraints and check the same boundaries over source imports, where imports under
# `#[cfg(test)]` do not count. Not every rule is modelled: compat-host, dev-crates, log-features, cursor-isolation,
# service-sessionidle-isolation, protocol-root and the package checks impl-unsafe and compat-naming have no constraint
# here, and core-through-abi is folded into binary_roots.

ael.Constraint("foundation_purity") {
    category = "policy"
    title = "Foundation crates hold no mechanism"
    statement = "Foundation crates name no engine crate, no composition root, and none of Smithay, wayland-*, a GPU renderer or zbus, so every role can link them."
    scope = [ref.component("foundation")]
}

ael.Constraint("engine_isolation") {
    category = "policy"
    title = "Engine crates meet through hubs"
    statement = "Mechanism crates reach each other only through gnoblin-backend and the scene, frame and input hubs, and none names the composition root."
    scope = [ref.component("compositor")]
}

ael.Constraint("client_side_isolation") {
    category = "policy"
    title = "IPC clients do not link the compositor"
    statement = "The plugin host, tree client, services role, agents and portal backend are IPC clients and name no compositor or engine crate."
    scope = [ref.component("plugin_host"), ref.component("tree_client"), ref.component("desktop_services"), ref.component("portal_backend")]
}

ael.Constraint("compat_isolation") {
    category = "policy"
    title = "Compat adapters stay apart"
    statement = "A compat adapter names no other adapter and no engine or compositor crate; only the Wayland redirect adapters name gnoblin-wayland and only the XSETTINGS adapter names gnoblin-xwayland."
    scope = [ref.component("compat")]
}

ael.Constraint("a11y_purity") {
    category = "policy"
    title = "Accessibility is pure state"
    statement = "gnoblin-a11y depends only on foundation crates, so its state machines test without a session."
    scope = [ref.component("a11y")]
}

ael.Constraint("portal_crates") {
    category = "policy"
    title = "Dialog models are plain data"
    statement = "gnoblin-portal-core names only the schema, secret and types crates and gnoblin-dialog-api only portal-core, secret and types, so no UI, paint or text library enters them."
    scope = [ref.component("dialog_models")]
}

ael.Constraint("pipewire_export_isolation") {
    category = "policy"
    title = "PipeWire stays in few crates"
    statement = "Only gnoblin-wayland names the PipeWire export, and the export names only the frame, capture, lock and types crates."
    scope = [ref.component("pipewire_export")]
}

ael.Constraint("devkit_isolation") {
    category = "policy"
    title = "The devkit is a session client"
    statement = "gnoblin-devkit names only the client, proto, configuration, KDL reader, lookup, model and log crates, and its window stack reaches no other crate."
    scope = [ref.component("devkit")]
}

ael.Constraint("types_roots") {
    category = "policy"
    title = "Primitives depend on nothing"
    statement = "gnoblin-types holds the shared primitives and depends on no workspace crate, so a value type never pulls policy or mechanism in."
    scope = [ref.component("types")]
}

ael.Constraint("binary_roots") {
    category = "policy"
    title = "The launcher is no composition root"
    statement = "gnoblin-bin names only role entry crates, the config and proto contracts, the log facade and the compat host, and reaches the compositor through libgnoblin-core.so.1 alone."
    scope = [ref.component("launcher")]
}

ael.Constraint("log_isolation") {
    category = "policy"
    title = "The log facade is a leaf"
    statement = "gnoblin-log names no workspace crate, so logging never drags another crate's graph into a role."
    scope = [ref.component("log")]
}

ael.Constraint("keyring_isolation") {
    category = "policy"
    title = "Keyring crates are leaves"
    statement = "Among workspace crates the PAM module names only the hand-off, the hand-off names none, the store names only the log facade, and the service names only the store, the hand-off and the log facade, so login and keyring processes never load the compositor's graph."
    scope = [ref.component("keyring")]
}

ael.Constraint("agent_isolation") {
    category = "policy"
    title = "Some agents name only logging"
    statement = "The privacy and notification agents name only the log facade and the service test kit, so they cannot reach other agents or the compositor's graph."
    scope = [ref.component("privacy_agent"), ref.component("notification_agent")]
}

ael.Constraint("abi_leaf") {
    category = "policy"
    title = "ABI crates are SDK leaves"
    statement = "The core, std and services ABI crates name no workspace crate except the core ABI, so a plugin compiles nothing of the compositor through them."
    scope = [ref.component("core_abi"), ref.component("std_abi"), ref.component("services_abi")]
}

ael.Constraint("sdk_isolation") {
    category = "policy"
    title = "SDK crates name only SDK crates"
    statement = "Crates compiled into every plugin name only other SDK crates, plus build-time schema and generator edges that ship no code."
    scope = [ref.component("core_sdk"), ref.component("std_sdk"), ref.component("services_sdk"), ref.component("sdk_facade")]
}

ael.Constraint("sdkgen_isolation") {
    category = "policy"
    title = "The generator reads only sources"
    statement = "gnoblin-sdkgen names the schema and the ABI crates and no crate that consumes its output, so the build stays acyclic."
    scope = [ref.component("sdkgen")]
}

ael.Constraint("impl_sealed") {
    category = "policy"
    title = "Implementation libraries are sealed"
    statement = "No crate links gnoblin-core-impl, gnoblin-std-impl or gnoblin-services-impl as a normal or build dependency; the loader opens them by file name."
    scope = [ref.component("core_impl"), ref.component("std_impl"), ref.component("services_impl")]
}

ael.Constraint("std_below_core") {
    category = "policy"
    title = "Nothing below std names std"
    statement = "Foundation, engine, client-side, core SDK and composition crates name no std crate, so a core build compiles no std code."
    scope = [ref.component("std_library")]
}

ael.Constraint("services_beside_std") {
    category = "policy"
    title = "Services sit beside std"
    statement = "The services library names no std crate, and no core, std, foundation, engine or client crate names a services crate."
    scope = [ref.component("services_library")]
}

ael.Constraint("protocol_layering") {
    category = "policy"
    title = "Protocol crates stay below the engine"
    statement = "Protocol crates name the api seam, gnoblin-wayland-types, shared protocol crates, foundation crates, the engine hubs and external crates only, and never the Wayland engine or composition root; only gnoblin-wayland names the aggregate, and only the aggregate names a protocol crate."
    description = "deps.rs checks the first half as protocol-layering and the second as protocol-root. ael resolves no import into the crates under crates/protocols/, so it enforces none of the forbids that cite this constraint and reports the declared uses into the tier as absences; cargo xtask deps is the check."
    scope = [ref.component("wayland_protocols")]
}

impl.Bind(ref.constraint("foundation_purity")) {
    verified_by = [
        impl.symbol("a_foundation_crate_may_not_name_the_pure_scene_crate")
    ]
}

impl.Bind(ref.constraint("engine_isolation")) {
    verified_by = [
        impl.symbol("an_engine_crate_still_may_not_depend_on_another_mechanism_crate")
        impl.symbol("the_pure_scene_crate_may_not_depend_on_an_engine_crate")
        impl.symbol("the_input_hub_may_name_the_backend_but_no_other_mechanism_crate")
        impl.symbol("the_render_frame_may_depend_on_the_scene_and_nothing_upward")
    ]
}

impl.Bind(ref.constraint("client_side_isolation")) {
    verified_by = [
        impl.symbol("the_plugin_host_may_not_link_the_compositor_or_the_engine")
        impl.symbol("a_service_crate_may_not_depend_on_the_engine")
    ]
}

impl.Bind(ref.constraint("compat_isolation")) {
    verified_by = [
        impl.symbol("a_compat_adapter_may_link_the_services_library_but_not_the_engine")
    ]
}

impl.Bind(ref.constraint("a11y_purity")) {
    verified_by = [
        impl.symbol("the_real_workspace_has_no_violations")
    ]
}

impl.Bind(ref.constraint("portal_crates")) {
    verified_by = [
        impl.symbol("the_dialog_crates_are_plain_data_and_name_no_ui_library")
    ]
}

impl.Bind(ref.constraint("pipewire_export_isolation")) {
    verified_by = [
        impl.symbol("the_pipewire_export_may_name_only_its_allowed_crates")
        impl.symbol("only_the_wayland_crate_may_name_the_pipewire_export")
    ]
}

impl.Bind(ref.constraint("devkit_isolation")) {
    verified_by = [
        impl.symbol("the_devkit_is_a_client_with_a_window_stack_no_other_crate_shares")
    ]
}

impl.Bind(ref.constraint("types_roots")) {
    verified_by = [
        impl.symbol("the_real_workspace_has_no_violations")
    ]
}

impl.Bind(ref.constraint("binary_roots")) {
    verified_by = [
        impl.symbol("the_session_binary_may_not_depend_on_a_subsystem")
        impl.symbol("the_session_binary_may_build_against_the_core_abi_crate_but_not_call_it")
    ]
}

impl.Bind(ref.constraint("log_isolation")) {
    verified_by = [
        impl.symbol("the_logging_facade_may_not_depend_on_a_workspace_crate")
    ]
}

impl.Bind(ref.constraint("keyring_isolation")) {
    verified_by = [
        impl.symbol("the_real_workspace_has_no_violations")
    ]
}

impl.Bind(ref.constraint("agent_isolation")) {
    verified_by = [
        impl.symbol("the_privacy_agent_names_only_the_log_facade_and_links_pipewire")
        impl.symbol("the_notification_agent_names_only_the_log_facade_and_the_test_kit")
    ]
}

impl.Bind(ref.constraint("abi_leaf")) {
    verified_by = [
        impl.symbol("the_abi_crate_and_the_macro_crate_name_no_workspace_crate")
    ]
}

impl.Bind(ref.constraint("sdk_isolation")) {
    verified_by = [
        impl.symbol("an_sdk_crate_names_only_sdk_crates_among_the_workspace_crates")
    ]
}

impl.Bind(ref.constraint("sdkgen_isolation")) {
    verified_by = [
        impl.symbol("the_generator_names_the_schema_and_the_abi_crates_and_no_consumer_of_its_output")
    ]
}

impl.Bind(ref.constraint("impl_sealed")) {
    verified_by = [
        impl.symbol("an_implementation_crate_is_a_development_dependency_only")
    ]
}

impl.Bind(ref.constraint("std_below_core")) {
    verified_by = [
        impl.symbol("nothing_below_std_names_a_std_crate")
        impl.symbol("the_fallback_window_manager_names_the_provider_trait_and_the_primitives_only")
    ]
}

impl.Bind(ref.constraint("services_beside_std")) {
    verified_by = [
        impl.symbol("the_real_workspace_has_no_violations")
    ]
}

impl.Bind(ref.constraint("protocol_layering")) {
    verified_by = [
        impl.symbol("a_protocol_crate_names_the_api_crate_and_the_shared_crates_and_no_compositor")
        impl.symbol("the_api_crate_is_the_bottom_of_the_protocol_tier")
        impl.symbol("only_the_compositor_engine_depends_on_the_aggregate_and_only_the_aggregate_on_a_protocol_crate")
    ]
}
