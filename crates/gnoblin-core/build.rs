//! Links the installed core without building it, and writes the generated half of the SDK.
//!
//! The link stub (`GNOBLIN_CORE_LIB_DIR` for a real library) is what makes a plugin record `NEEDED libgnoblin-core.so.1`
//! and no copy of the core. See `gnoblin_core_abi::build_support`. The
//! `panic = "abort"` refusal is in `src/lib.rs` (`cfg(panic)`): a build script cannot see the profile's panic setting.
//!
//! The schema's names, the typed node classes, the error kinds and the typed classes of `gnoblin.model` are rendered by `gnoblin-sdkgen` into `OUT_DIR` on every
//! build that the schema, the ABI crate or the generator changed; nothing of them is committed (`src/lib.rs` includes the file).

fn main() {
    // A program plugin (feature `program`) reaches the compositor over its bridge and links no core at all.
    if std::env::var_os("CARGO_FEATURE_PROGRAM").is_none() {
        gnoblin_core_abi::build_support::link_core(&[]);
    }
    gnoblin_sdkgen::emit_for_build(&["rust", "object-api"]);
}
