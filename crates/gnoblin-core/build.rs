//! Links the installed core without building it, as `gnoblin`'s build script does for a plugin.
//!
//! The link stub (`GNOBLIN_CORE_LIB_DIR` for a real library) is what makes `libgnoblin-std` and `libgnoblin-services` record
//! `NEEDED libgnoblin-core.so.1` and no copy of the core. See `gnoblin_core_abi::build_support`. The typed API is the committed
//! render in `crates/gnoblin/src/generated`; nothing is generated here.

fn main() {
    // A program plugin (feature `program`) reaches the compositor over its bridge and links no core at all.
    if std::env::var_os("CARGO_FEATURE_PROGRAM").is_none() {
        gnoblin_core_abi::build_support::link_core(&[]);
    }
}
