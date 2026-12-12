import ael
import ael.impl
import ael.ref

# Which compositor and client versions may talk (gnoblin-proto's version rule), and which file a plugin's name
# resolves to (gnoblin-plugin-lookup).

ael.Invariant("ipc_versions_follow_the_caret_rule") {
    category = "consistency"
    title = "IPC versions follow the caret rule"
    statement = "A compositor accepts a client built against version A when it is at least A and the leftmost non-zero part of A matches, and a refusal names both versions."
    description = "For 0.x the leftmost non-zero part is the minor and for 0.0.x the patch, as Cargo resolves ^0.2 and ^0.0.3. A release that removes or reshapes a released member bumps that part, so an older client is refused instead of failing later."
    scope = [ref.component("ipc")]
}

ael.Invariant("plugin_files_resolve_in_one_order") {
    category = "security"
    title = "Plugin files resolve in one order"
    statement = "A plugin's file is the path of its block, then the user plugin directory, then the installed data directories, then the core's bundled directory, and the first match wins."
    description = "A user or installed plugin with a bundled plugin's name replaces the bundled one and says which file it replaced. Two candidates for one name in one directory, a native library and a program included, are an error that names both."
    scope = [ref.component("desktop_policy")]
}

ael.Operation(ref.component("desktop_policy"), "find_plugin") {
    title = "Find a plugin's file"
    statement = "gnoblin_plugin_lookup::find resolves one plugin name to a native library or a program, with its source and what it replaced."
    effects = ["io"]
    errors = {
        Ambiguous = "Two candidates for one name in one directory; the error names both."
        NotFound = "No directory has the plugin; the error names every directory searched and how to turn the plugin off."
        PathMissing = "The block's path names nothing that is there; the error gives the path as written and what it resolved to."
    }
    preserves = [ref.invariant("plugin_files_resolve_in_one_order")]
}

ael.Operation(ref.component("ipc"), "check_version") {
    interface = ref.interface("ipc_handshake")
    title = "Check a client version"
    statement = "version::check applies the caret rule to a client's handshake version and returns a Mismatch that names both versions."
    effects = {forbids = ["io", "blocking"]}
    preserves = [ref.invariant("ipc_versions_follow_the_caret_rule")]
}

impl.Bind(ref.invariant("ipc_versions_follow_the_caret_rule")) {
    verified_by = [
        impl.symbol("accepts_a_newer_patch_on_the_same_leftmost_non_zero_part")
        impl.symbol("refuses_an_older_compositor")
        impl.symbol("refuses_a_changed_leftmost_non_zero_part")
        impl.symbol("the_refusal_names_both_versions")
    ]
}
impl.Bind(ref.invariant("plugin_files_resolve_in_one_order")) {
    verified_by = [
        impl.symbol("a_path_wins_over_every_directory_and_is_expanded_and_resolved")
        impl.symbol("a_user_plugin_replaces_an_installed_one_which_replaces_a_bundled_one")
        impl.symbol("two_names_of_one_plugin_in_one_directory_are_an_error_naming_both")
        impl.symbol("a_native_library_and_a_program_of_one_name_in_one_directory_are_ambiguous")
    ]
}
impl.Bind(ref.component("desktop_policy").operation("find_plugin")) {
    code = [impl.symbol("find", file="crates/gnoblin-plugin-lookup/src/find.rs")]
}
impl.Bind(ref.component("ipc").operation("check_version")) {
    code = [impl.symbol("check", file="crates/gnoblin-proto/src/version.rs")]
}
