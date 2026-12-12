//! Links the installed std library without building it, and writes the typed classes of `gnoblin.std`.
//!
//! The link stub (`GNOBLIN_STD_LIB_DIR` for a real library) is what makes a std plugin record `NEEDED libgnoblin-std.so.1` and no copy of
//! the library. See `gnoblin_std_abi::build_support`. The core is linked the same way
//! by the `gnoblin-core` crate this one depends on, so the plugin records `NEEDED libgnoblin-core.so.1` once and the chain is
//! plugin -> std -> core.

fn main() {
    // A program plugin (feature `program`) is served std's classes over its bridge and links no std library.
    if std::env::var_os("CARGO_FEATURE_PROGRAM").is_none() {
        gnoblin_std_abi::build_support::link_std();
    }
    gnoblin_sdkgen::emit_for_build(&["object-api"]);
}
