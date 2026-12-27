import ael
import ael.impl
import ael.ref

# The costliest edit paths, modelled from the code and the tests that guard them:
#   R4  the plugin C ABI, the IPC handshake, the tree transaction wire
#   R3  the plugin host lifecycle, compositor-thread plugin hooks, the keyring, the last-good configuration store

# ---------------------------------------------------------------------------------------------------------------
# Interfaces (R4)
# ---------------------------------------------------------------------------------------------------------------

ael.Interface("plugin_c_abi") {
    mechanism = "plugin"
    compatibility = "Append-only within a major once released: abi.lock records every symbol, constant and struct layout with its version, and after the lock's released line covers an entry, its removal or retype fails abi-check."
    title = "Plugin C ABI"
    statement = "Plugins reach libgnoblin-core, -std and -services through repr(C) types, integer error codes and one versioned function table per library behind a few exported symbols."
    description = "A struct that starts with a size field may grow at its end; any other layout change is breaking. Every lock currently reads released none, so the ABI is still unstable: a change only makes the lock stale, and --update records it."
    preserves = [ref.invariant("no_rust_type_crosses_the_abi")]
}

ael.Interface("ipc_handshake") {
    mechanism = "wire"
    compatibility = "The fixed 20-byte first frame (magic GNBL, kind, three u32 version parts) stays readable by every version; later frames are length-prefixed Protocol Buffers."
    title = "IPC handshake"
    statement = "The client sends Hello with its version and the compositor answers Accept with its own or Refuse with the version it serves, before any protobuf frame."
    preserves = [ref.invariant("handshake_carries_no_grant")]
}

ael.Interface("tree_transaction") {
    mechanism = "wire"
    compatibility = "The validator's MAX_OPS is gnoblin_proto::TREE_MAX_OPS, so a plugin's gate splits a long tick at the number the validator refuses at."
    title = "Tree transaction"
    statement = "A plugin edits the tree with a batch of set, call, new, insert and destroy ops that the compositor applies all or nothing."
    preserves = [ref.invariant("tree_transaction_is_atomic"), ref.invariant("window_nodes_belong_to_the_compositor")]
}

# ---------------------------------------------------------------------------------------------------------------
# Invariants
# ---------------------------------------------------------------------------------------------------------------

ael.Decision("abi_append_only_after_release") {
    title = "The ABI freezes per lock at release"
    statement = "Once a library's abi.lock released line covers an entry, abi-check fails any removal or retype of it, and a struct starting with a size field may only grow at its end."
    rationale = "A plugin built for 1.0 must run on every 1.x, and one built for a newer minor must degrade function by function on an older core; a checked plain-text lock shows a reviewer every ABI change."
    description = "The core, std and services locks each carry their own released line, and all three read released none, so today abi-check fails no change and only reports a stale lock. Each library's rule starts with the commit that sets its own line."
    governs = [ref.interface("plugin_c_abi"), ref.component("core_abi"), ref.component("std_abi"), ref.component("services_abi")]
}

ael.Invariant("no_rust_type_crosses_the_abi") {
    category = "safety"
    title = "No Rust type crosses the ABI"
    statement = "Only repr(C) values cross the plugin boundary, and a panic in a core export or a plugin callback is contained, logged and returned as an error code."
    scope = [ref.component("core_abi"), ref.component("core_impl")]
}

ael.Invariant("one_core_per_process") {
    category = "safety"
    title = "One core per process"
    statement = "Plugins and std link libgnoblin-core.so.1 dynamically through a stub that records its SONAME, so no plugin carries a copy of the compositor."
    scope = [ref.component("sdk_facade"), ref.component("core_sdk"), ref.component("bundled_plugins")]
}

ael.Invariant("retired_generation_cannot_call_back") {
    category = "safety"
    title = "Retired generations stay retired"
    statement = "After a generation retires, its registrations are removed, its callbacks never run again and every call it makes is refused with E_RETIRED."
    scope = [ref.component("plugin_host")]
}

ael.Invariant("failed_reload_keeps_running_plugin") {
    category = "liveness"
    title = "A failed reload keeps the plugin"
    statement = "Every refusal of a reload (load, init, init budget) happens before the serving generation's first shutdown hook, so a failed reload leaves the old generation serving."
    scope = [ref.component("plugin_host")]
}

ael.Invariant("plugins_fail_alone") {
    category = "liveness"
    title = "Plugins fail alone"
    statement = "Each plugin has its own generation chain, so one plugin's reload, fault or failure never touches another plugin's generations."
    scope = [ref.component("plugin_host")]
}

ael.Invariant("hook_removal_waits_for_its_call") {
    category = "safety"
    title = "Hook removal waits for its call"
    statement = "PluginHooks::remove returns only after a running call of that hook ends, and a staged generation's hooks run only after it activates."
    description = "The wait always ends because a hook never calls a table function that waits for the plugin host thread. Two generations of one plugin never both filter an event."
    scope = [ref.component("wayland_engine")]
}

ael.Invariant("compositor_thread_hook_budget") {
    category = "budget"
    title = "Compositor-thread hooks are timed"
    statement = "Every input, hit-test, frame and protocol hook call is timed against its budget and an overrun is logged with the plugin's name at most once a second."
    description = "The budgets are constants in plugin_hooks.rs: 1 ms for input filters and hit tests, 2 ms for frame hooks and plugin protocols. Nothing can stop a hook that hangs; it hangs the compositor."
    scope = [ref.component("wayland_engine")]
}

ael.Invariant("tree_transaction_is_atomic") {
    category = "consistency"
    title = "Tree transactions are atomic"
    statement = "validate_and_apply runs a batch on a clone of the scene and swaps it in only when every op passes, so a refused batch leaves the scene unchanged."
    scope = [ref.component("scene")]
}

ael.Invariant("window_nodes_belong_to_the_compositor") {
    category = "security"
    title = "Window nodes belong to the compositor"
    statement = "A plugin may not make a window or surface node, move or destroy a window's toplevel surface node, or nest one window node in another."
    scope = [ref.component("scene")]
}

ael.Invariant("secrets_never_logged") {
    category = "security"
    title = "Secrets stay out of logs"
    statement = "Passwords and secret values travel as SecretText, whose Debug output never shows the text and whose buffer is wiped in place."
    scope = [ref.component("secret"), ref.component("scene"), ref.component("tree_client"), ref.component("polkit_auth"), ref.component("dialog_models")]
}

ael.Invariant("keyring_refuses_damaged_files") {
    category = "safety"
    title = "Damaged keyrings are refused"
    statement = "Opening a keyring with the wrong key, a truncated file or a damaged page fails with a named error rather than reading the file as empty."
    scope = [ref.component("keyring_store")]
}

ael.Invariant("last_good_is_atomic_and_private") {
    category = "security"
    title = "Last-good store is atomic and private"
    statement = "Store::save writes, syncs and renames a 0600 file in a 0700 directory, and Store::load refuses a file another user can read or one stored for another path."
    scope = [ref.component("config")]
}

ael.Invariant("handshake_carries_no_grant") {
    category = "security"
    title = "The handshake grants nothing"
    statement = "The handshake frame carries only versions; the compositor decides what a peer may call from its kernel identity."
    scope = [ref.component("ipc")]
}

ael.Assumption("pam_module_never_decides_login") {
    title = "The PAM module decides nothing"
    statement = "pam_sm_authenticate, pam_sm_setcred and pam_sm_acct_mgmt return PAM_IGNORE, and the session and password entry points return PAM_SUCCESS whatever the hand-off did, so the module never fails or grants a login."
    description = "No test drives the entry points (issue #741)."
    if_broken = "A sufficient PAM entry for the module could let a login through, or a hand-off failure could lock the user out."
}

# ---------------------------------------------------------------------------------------------------------------
# State and operations
# ---------------------------------------------------------------------------------------------------------------

ael.State(ref.component("plugin_host"), "generations") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    phases = ["staged", "active", "retired"]
    transitions = [
        ael.Transition {
            from = "staged"
            to = "active"
            via = [ref.component("plugin_host").operation("commit")]
            condition = "load, init and the init budget all succeeded"
        }
        ael.Transition {
            from = "staged"
            to = "retired"
            via = [ref.component("plugin_host").operation("abandon")]
            condition = "a refusal, or the Staged token dropped unconsumed"
        }
        ael.Transition {
            from = "active"
            to = "retired"
            via = [ref.component("plugin_host").operation("commit")]
            condition = "a newer generation took over; a generation that stops or fails is retired by its host through the lifecycle after the strike supervisor answers"
        }
    ]
    title = "Plugin generations"
    statement = "One generation per load of a plugin's module, each owning its registrations; the plugin host thread is the only writer."
    description = "A retired native module is never unmapped: it stays on the bounded retire list until the process ends."
    preserves = [ref.invariant("retired_generation_cannot_call_back"), ref.invariant("plugins_fail_alone")]
}

ael.Operation(ref.component("plugin_host"), "stage") {
    title = "Stage a generation"
    statement = "Lifecycle::stage loads a unique copy of the module, checks its entry and runs init, returning a move-only Staged token."
    writes = [ref.component("plugin_host").state("generations")]
    effects = ["io", "unsafe"]
    post = ["The staged generation's registrations receive nothing until it is committed."]
    errors = {LoadError = "The module did not load, its entry was refused or init failed; the serving generation is untouched."}
    preserves = [ref.invariant("failed_reload_keeps_running_plugin")]
}

ael.Operation(ref.component("plugin_host"), "commit") {
    title = "Commit a reload"
    statement = "Lifecycle::commit ends the serving generation's shutdown hooks, hands over to the staged one and retires the old one, in that one order."
    reads = [ref.component("plugin_host").state("generations")]
    writes = [ref.component("plugin_host").state("generations")]
    pre = ["The Staged token came from this lifecycle's stage."]
    post = ["The new generation is active and the old one refuses every call with E_RETIRED."]
    errors = {ReloadFailure = "A refusal before the first shutdown hook; the old generation keeps serving and the failure is kept for the status."}
    preserves = [ref.invariant("failed_reload_keeps_running_plugin"), ref.invariant("retired_generation_cannot_call_back")]
}

ael.Operation(ref.component("plugin_host"), "abandon") {
    title = "Abandon a stage"
    statement = "Lifecycle::abandon retires a staged generation that never served, leaving no registration and running no callback."
    writes = [ref.component("plugin_host").state("generations")]
    post = ["The serving generation is untouched."]
}

ael.Operation(ref.component("plugin_host"), "record_fault") {
    title = "Record a fault"
    statement = "StrikeSupervisor::record_fault counts an interrupted or panicked generation and decides between restaging and giving up."
    description = "StrikePolicy::default: 3 strikes within 30 s latch Degraded, and restaging resumes after a 300 s cool-down or a user reload. The supervisor reads only a Clock and its own strike queue; the caller retires the generation."
    effects = {forbids = ["io", "blocking"]}
    preserves = [ref.invariant("plugins_fail_alone")]
}

ael.Flow("plugin_reload") {
    mode = "pipeline"
    trigger = "A watched plugin file changes, gnoblinctl reloads, or config.kdl changes the plugin's block"
    steps = [
        ref.component("plugin_host").operation("stage")
        ael.Step(ref.component("plugin_host").operation("commit")) {
            action = "Commit when every refusal check passed"
            on_error = ref.component("plugin_host").operation("abandon")
        }
    ]
    title = "Plugin hot reload"
    statement = "A reload stages a new generation, runs its init, then commits it or abandons it, so the running plugin survives every refused reload."
    preserves = [ref.invariant("failed_reload_keeps_running_plugin"), ref.invariant("retired_generation_cannot_call_back")]
}

ael.Decision("retired_modules_stay_mapped") {
    title = "Retired modules stay mapped"
    statement = "Each reload loads a unique copy of the module, and no shipped session unmaps a retired copy while the process runs."
    rationale = "A callback, thread or TLS destructor of retired code may still run, and unmapping under it crashes the compositor."
    rejected_alternatives = {dlclose_on_retire = "dlclose while retired code can still run is the crash the retire list exists to avoid."}
    governs = [ref.component("plugin_host").state("generations")]
    description = "The cost is one idle library copy per reload, kept bounded and visible: past RetirePolicy::max_retained the next load is refused with a text that says to restart. RetirePolicy::allow_unload, off by default, lets a module that proves it is unreachable be unmapped; only the test driver turns it on."
}

ael.Operation(ref.component("wayland_engine"), "remove_hook") {
    title = "Remove a plugin hook"
    statement = "PluginHooks::remove takes a hook out of the compositor thread's table and waits for its running call to return."
    effects = ["blocking"]
    post = ["Nothing of the hook runs again, so the caller may free what it used."]
    preserves = [ref.invariant("hook_removal_waits_for_its_call")]
}

ael.Operation(ref.component("scene"), "validate_and_apply") {
    interface = ref.interface("tree_transaction")
    title = "Validate and apply a transaction"
    statement = "validate_and_apply checks each op against the scene as earlier ops left it and applies the batch all or nothing."
    effects = {forbids = ["io"]}
    errors = {
        "too-large" = "The batch has more than MAX_OPS ops; refused before any op runs."
        "not-owner" = "A plugin made a window or surface node, or moved or destroyed a node the compositor parented."
        "window-nested" = "The op would put a window node under another window node."
    }
    post = ["On refusal, failed_op names the first failing op and the scene is exactly as it was."]
    preserves = [ref.invariant("tree_transaction_is_atomic"), ref.invariant("window_nodes_belong_to_the_compositor")]
}

ael.Operation(ref.component("ipc"), "respond_to_hello") {
    interface = ref.interface("ipc_handshake")
    title = "Answer a handshake"
    statement = "Handshake::respond accepts a compatible client's Hello or returns a Mismatch that names both versions."
    effects = {forbids = ["io"]}
    preserves = [ref.invariant("handshake_carries_no_grant")]
}

ael.State(ref.component("keyring_store"), "keyring_file") {
    form = "store"
    persistence = "disk"
    access = "owner_only"
    title = "Keyring file"
    statement = "One SQLCipher file of collections, items and attributes, every page encrypted under a key from the passphrase."
    preserves = [ref.invariant("keyring_refuses_damaged_files")]
}

ael.Operation(ref.component("keyring_store"), "open") {
    title = "Open a keyring"
    statement = "Keyring::open opens an existing keyring file with a passphrase and never creates a missing one."
    description = "An empty passphrase never reaches it: Passphrase::new refuses one with EmptyPassphrase."
    reads = [ref.component("keyring_store").state("keyring_file")]
    effects = ["io"]
    errors = {
        WrongKey = "The passphrase does not decrypt the file, or its first page is damaged; the two cannot be told apart."
        Corrupt = "The key opened the file, but it fails the integrity check, has a damaged later page or is not a keyring."
        Missing = "The file does not exist; open never creates it."
        NewerSchema = "A newer schema than this crate reads wrote the file."
    }
    preserves = [ref.invariant("keyring_refuses_damaged_files")]
}

ael.State(ref.component("config"), "last_good") {
    form = "store"
    persistence = "disk"
    access = "owner_only"
    title = "Last-good document"
    statement = "The last accepted configuration document per config path, plus the plugin settings layer, kept in a private state directory."
    preserves = [ref.invariant("last_good_is_atomic_and_private")]
}

ael.Operation(ref.component("config"), "accept") {
    title = "Accept a document"
    statement = "Store::accept stores a usable document as last good, or falls back to the last accepted one when the new one cannot be used."
    reads = [ref.component("config").state("last_good")]
    writes = [ref.component("config").state("last_good")]
    effects = ["io"]
    errors = {StoreError = "The save failed; the accepted document is kept in memory and the failure is reported."}
    preserves = [ref.invariant("last_good_is_atomic_and_private")]
}

ael.Flow("config_fallback") {
    mode = "recovery"
    recovers = [ref.component("config").state("last_good")]
    trigger = "Login with a config.kdl that has a syntax error or a value the loader cannot finish"
    steps = [
        ref.component("config").operation("accept")
        "Re-validate the stored document for this config path; refuse it when an older schema no longer accepts a key"
        "Start from the embedded defaults when no stored document is usable"
    ]
    title = "Configuration fallback"
    statement = "A config that cannot be used falls back to the last accepted document for its path, and only then to the embedded defaults."
    preserves = [ref.invariant("last_good_is_atomic_and_private")]
}

ael.Operation(ref.component("keyring_pam"), "authenticate") {
    title = "PAM authenticate"
    statement = "pam_sm_authenticate keeps the login password in PAM data for the session stage and returns PAM_IGNORE."
    effects = ["unsafe"]
}

ael.Operation(ref.component("keyring_pam"), "open_session") {
    title = "PAM open session"
    statement = "pam_sm_open_session hands the kept password to the keyring service, wipes it and returns PAM_SUCCESS whatever the hand-off did."
    effects = ["io", "unsafe"]
}

ael.Decision("fixed_layout_handshake") {
    title = "Fixed-layout handshake"
    statement = "The first IPC frame is a fixed 20-byte layout, not a Protocol Buffers message."
    rationale = "A fixed layout is readable by any future version, so two sides that disagree still learn both versions."
    rejected_alternatives = {protobuf_handshake = "A message that must decode before it can be read may not decode across versions, so the peer learns only 'bad message'."}
    governs = [ref.interface("ipc_handshake")]
}

# ---------------------------------------------------------------------------------------------------------------
# Bindings
# ---------------------------------------------------------------------------------------------------------------

impl.Bind(ref.interface("plugin_c_abi")) {
    code = [
        impl.file("crates/gnoblin-core-abi/abi.lock", "the checked core ABI manifest")
        impl.file("crates/gnoblin-std-abi/abi.lock", "the checked std ABI manifest")
        impl.file("crates/gnoblin-services-abi/abi.lock", "the checked services ABI manifest")
        impl.file("crates/gnoblin/src/__private/abi/exports.txt", "the core library's exported symbols")
    ]
}
impl.Bind(ref.decision("abi_append_only_after_release")) {
    verified_by = [
        impl.symbol("removing_or_retyping_a_released_entry_is_breaking")
        impl.symbol("an_extensible_struct_may_grow_and_a_fixed_one_may_not")
        impl.symbol("the_checked_in_locks_match_the_abi_crates")
        impl.symbol("a_plugin_built_for_the_next_minor_degrades_on_the_old_core_and_uses_the_added_function_on_the_new_one")
    ]
}
impl.Bind(ref.invariant("no_rust_type_crosses_the_abi")) {
    verified_by = [impl.symbol("the_real_abi_manifests_every_kind_and_every_field"), impl.symbol("a_panic_in_a_callback_and_in_a_core_export_is_contained_and_logged")]
}
impl.Bind(ref.invariant("one_core_per_process")) {
    verified_by = [
        impl.symbol("a_core_only_plugin_passes_and_a_copy_of_the_core_is_caught")
        impl.symbol("a_core_only_plugin_may_not_link_another_gnoblin_library")
    ]
}
impl.Bind(ref.invariant("retired_generation_cannot_call_back")) {
    verified_by = [
        impl.symbol("a_callback_of_a_retired_generation_is_never_run_again")
        impl.symbol("a_retired_generation_cannot_register_and_its_release_is_handed_back_unrun")
    ]
}
impl.Bind(ref.invariant("failed_reload_keeps_running_plugin")) {
    verified_by = [
        impl.symbol("every_refusal_comes_before_the_first_shutdown_hook")
        impl.symbol("a_failed_init_keeps_the_old_generation_and_leaves_no_trace_of_the_new_one")
    ]
}
impl.Bind(ref.invariant("plugins_fail_alone")) {
    verified_by = [impl.symbol("two_plugins_each_have_a_chain_and_a_reload_or_failure_of_one_leaves_the_other_alone")]
}
impl.Bind(ref.invariant("hook_removal_waits_for_its_call")) {
    verified_by = [
        impl.symbol("a_removal_waits_for_the_running_call_of_its_hook")
        impl.symbol("a_staged_generations_hooks_wait_for_its_activation_and_a_removed_hook_never_runs")
    ]
}
impl.Bind(ref.invariant("compositor_thread_hook_budget")) {
    verified_by = [impl.symbol("the_first_answer_that_is_not_default_decides_and_an_overrun_is_counted")]
}
impl.Bind(ref.invariant("tree_transaction_is_atomic")) {
    verified_by = [impl.symbol("failed_op_is_the_first_failing_op"), impl.symbol("a_valid_transaction_applies_every_op")]
}
impl.Bind(ref.invariant("window_nodes_belong_to_the_compositor")) {
    verified_by = [
        impl.symbol("a_plugin_cannot_make_a_window_node")
        impl.symbol("a_plugin_cannot_move_the_toplevel_surface_node")
        impl.symbol("a_plugin_cannot_destroy_the_toplevel_surface_node_or_its_window")
    ]
}
impl.Bind(ref.invariant("secrets_never_logged")) {
    verified_by = [impl.symbol("debug_never_shows_the_text"), impl.symbol("debug_of_a_call_carrier_never_shows_its_text")]
}
impl.Bind(ref.invariant("keyring_refuses_damaged_files")) {
    verified_by = [
        impl.symbol("a_wrong_key_is_reported_as_wrong_key")
        impl.symbol("a_truncated_file_is_refused_rather_than_read_as_empty")
        impl.symbol("a_damaged_later_page_is_reported_as_corruption")
    ]
}
impl.Bind(ref.invariant("last_good_is_atomic_and_private")) {
    verified_by = [
        impl.symbol("the_stored_document_is_private_and_leaves_no_temporary_file")
        impl.symbol("a_stored_document_readable_by_other_users_is_refused")
        impl.symbol("a_document_stored_for_another_path_is_refused")
    ]
}
impl.Bind(ref.invariant("handshake_carries_no_grant")) {
    verified_by = [impl.symbol("a_handshake_carries_no_grant")]
}
impl.Bind(ref.component("plugin_host").state("generations")) {
    code = [impl.symbol("GenerationState")]
}
impl.Bind(ref.component("plugin_host").operation("stage")) {
    code = [impl.symbol("Lifecycle::stage", file="crates/gnoblin-plugin-host/src/lifecycle/mod.rs")]
}
impl.Bind(ref.component("plugin_host").operation("commit")) {
    code = [impl.symbol("Lifecycle::commit", file="crates/gnoblin-plugin-host/src/lifecycle/mod.rs")]
    verified_by = [impl.symbol("a_reload_commits_in_one_order")]
}
impl.Bind(ref.component("plugin_host").operation("abandon")) {
    code = [impl.symbol("Lifecycle::abandon", file="crates/gnoblin-plugin-host/src/lifecycle/mod.rs")]
    verified_by = [impl.symbol("an_abandoned_stage_never_ends_and_leaves_the_serving_generation_alone")]
}
impl.Bind(ref.component("plugin_host").operation("record_fault")) {
    code = [impl.symbol("StrikeSupervisor::record_fault", file="crates/gnoblin-plugin-host/src/supervisor.rs")]
    verified_by = [
        impl.symbol("the_first_two_faults_restage_and_the_third_gives_up")
        impl.symbol("degraded_refuses_until_the_cool_down_passes_and_then_starts_clean")
    ]
}
impl.Bind(ref.decision("retired_modules_stay_mapped")) {
    verified_by = [impl.symbol("a_load_is_refused_once_the_limit_is_reached_and_not_before")]
}
impl.Bind(ref.component("wayland_engine").operation("remove_hook")) {
    code = [impl.symbol("PluginHooks::remove", file="crates/gnoblin-wayland/src/plugin_hooks.rs")]
}
impl.Bind(ref.component("scene").operation("validate_and_apply")) {
    code = [impl.symbol("validate_and_apply")]
}
impl.Bind(ref.component("ipc").operation("respond_to_hello")) {
    code = [impl.symbol("Handshake::respond", file="crates/gnoblin-proto/src/handshake.rs")]
    verified_by = [impl.symbol("accepts_a_compatible_client_and_names_both_versions_otherwise")]
}
impl.Bind(ref.component("keyring_store").operation("open")) {
    code = [impl.symbol("Keyring::open", file="crates/gnoblin-keyring-store/src/lib.rs")]
    verified_by = [
        impl.symbol("open_refuses_a_missing_file_without_creating_it")
        impl.symbol("a_wrong_key_is_reported_as_wrong_key")
        impl.symbol("a_damaged_later_page_is_reported_as_corruption")
    ]
}
impl.Bind(ref.component("config").operation("accept")) {
    code = [impl.symbol("Store::accept", file="crates/gnoblin-config/src/last_good.rs")]
    verified_by = [impl.symbol("accept_falls_back_to_the_last_accepted_document"), impl.symbol("accept_stores_the_document_it_accepted")]
}
impl.Bind(ref.component("config").state("last_good")) {
    code = [impl.symbol("Store", file="crates/gnoblin-config/src/last_good.rs")]
}
impl.Bind(ref.component("keyring_pam").operation("authenticate")) {
    code = [impl.symbol("pam_sm_authenticate")]
}
impl.Bind(ref.component("keyring_pam").operation("open_session")) {
    code = [impl.symbol("pam_sm_open_session")]
}
