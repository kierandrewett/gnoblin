//! Links the installed services library without building it, and writes the typed classes of `gnoblin.services`.
//!
//! The link stub (`GNOBLIN_SERVICES_LIB_DIR` for a real library) is what makes a plugin that uses services record
//! `NEEDED libgnoblin-services.so.1` and no copy of the library. See `gnoblin_services_abi::build_support`. The core is linked the same
//! way by the `gnoblin-core` crate this one depends on, so the plugin records `NEEDED libgnoblin-core.so.1` once and the chain is
//! plugin -> services -> core.

fn main() {
    // A program plugin (feature `program`) is served the services' classes over its bridge and links no services library.
    if std::env::var_os("CARGO_FEATURE_PROGRAM").is_none() {
        gnoblin_services_abi::build_support::link_services();
    }
    gnoblin_sdkgen::emit_for_build(&["object-api"]);
}
