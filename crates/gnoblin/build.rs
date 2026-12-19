//! Links the installed libraries without building them.
//!
//! A plugin records `NEEDED libgnoblin-core.so.1`, and `libgnoblin-std.so.1` with the feature `stdlib` or `libgnoblin-services.so.1`
//! with `services`, and no copy of any of them: the link is to a stub named like each library (see `src/__private/build_support.rs`),
//! or to the real library when `GNOBLIN_CORE_LIB_DIR`, `GNOBLIN_STD_LIB_DIR` or `GNOBLIN_SERVICES_LIB_DIR` names its directory. A
//! program plugin (feature `program`) reaches the compositor over its bridge and links none of them. The `panic = "abort"` refusal is
//! in `src/core_api.rs` (`cfg(panic)`): a build script cannot see the profile's panic setting.
//!
//! Nothing is generated here: the typed API is rendered once and committed (`cargo xtask sdk-render`).

/// The library identities, the same files the crate compiles. `build_support` calls the core's `crate::abi`.
#[path = "src/__private/abi/library.rs"]
#[allow(dead_code)]
mod abi;
#[path = "src/__private/build_support.rs"]
#[allow(dead_code)]
mod build_support;
#[path = "src/__private/services_abi/library.rs"]
#[allow(dead_code)]
mod services_abi;
#[path = "src/__private/std_abi/library.rs"]
#[allow(dead_code)]
mod std_abi;

use build_support::{StubSpec, link_library};

fn main() {
    let feature = |name: &str| std::env::var_os(format!("CARGO_FEATURE_{name}")).is_some();
    if feature("PROGRAM") {
        return;
    }
    build_support::link_core(&[]);
    if feature("STDLIB") {
        link_library(&StubSpec {
            link_name: std_abi::LINK_NAME,
            soname: std_abi::SONAME,
            symbols: std_abi::export_names().collect(),
            lib_dir_var: std_abi::LIB_DIR_VAR,
        });
    }
    if feature("SERVICES") {
        link_library(&StubSpec {
            link_name: services_abi::LINK_NAME,
            soname: services_abi::SONAME,
            symbols: services_abi::export_names().collect(),
            lib_dir_var: services_abi::LIB_DIR_VAR,
        });
    }
}
