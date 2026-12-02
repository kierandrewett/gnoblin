//! What a `build.rs` calls to link `libgnoblin-services` without building it first.
//!
//! The mechanism is the core's (`gnoblin_core_abi::build_support`): a generated stub named like the library, carrying the SONAME
//! `libgnoblin-services.so.1` and defining the three exports, so the link records `NEEDED libgnoblin-services.so.1` and nothing else of
//! ours, and the dynamic loader resolves the name to the installed library at run time. `GNOBLIN_SERVICES_LIB_DIR` points the link at
//! a real `libgnoblin-services.so` instead.

use gnoblin_core_abi::build_support::{StubSpec, link_library};

/// The stub of the services library.
pub fn stub_spec() -> StubSpec<'static> {
    StubSpec {
        link_name: crate::LINK_NAME,
        soname: crate::SONAME,
        symbols: crate::export_names().collect(),
        lib_dir_var: crate::LIB_DIR_VAR,
    }
}

/// Links the services library into the crate being built: the installed one when `GNOBLIN_SERVICES_LIB_DIR` names a directory,
/// otherwise a generated stub. Call it from `build.rs`.
pub fn link_services() {
    link_library(&stub_spec());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_services_stub_defines_the_services_exports_and_carries_its_soname() {
        let spec = stub_spec();
        assert_eq!(spec.soname, "libgnoblin-services.so.1");
        assert_eq!(spec.link_name, "gnoblin-services");
        let source = spec.source();
        for symbol in crate::export_names() {
            assert!(
                source.contains(&format!("void {symbol}(void) {{}}\n")),
                "{symbol} missing"
            );
        }
        assert!(!source.contains("void gnoblin_get_api"));
    }
}
