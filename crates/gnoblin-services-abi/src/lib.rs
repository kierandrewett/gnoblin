//! The C ABI between a plugin and `libgnoblin-services`.
//!
//! `libgnoblin-services.so.1` is the optional library of desktop services: the battery, audio and the privacy indicator, and in later
//! versions media players, notifications and the tray. It sits beside std, not above it: it depends on the core only, so a plugin that
//! uses only the core can read them without mapping std, and attaching it registers nothing with the core. Its clients of system
//! services (UPower on the system bus, PipeWire, the session's privacy agent) run inside the library, at process scope, so their
//! connections outlive plugin generations.
//!
//! It is reached the way std is, through one versioned table behind a few exported symbols (`exports.txt`). The table has one function
//! past its header, `object_api`: every service is a class of the catalog of `gnoblin.services` (`schema/`, one file per module) served
//! through the object protocol, so a service adds classes to the catalog and no function to the table. Its `abi.lock` is
//! `crates/gnoblin-services-abi/abi.lock`, checked by `cargo xtask abi-check` beside the core's and std's, and the surface locks of
//! the catalog are `schema/lock/<module>.lock`, checked by `cargo xtask gen-sdks --check`.
//!
//! ## Versioning
//!
//! [`ABI_MAJOR`] is the SONAME major. Within a major the table only grows. The ABI is unstable until 0.2.0 ships, as the
//! core's is. A change of [`ABI_MAJOR`] comes with a breaking version of the SDK crates, as the core's does (see
//! `gnoblin_core_abi`, "Versioning").

pub mod types;

#[cfg(feature = "build-support")]
pub mod build_support;

pub use types::*;

use gnoblin_core_abi::reflect::Reflection;

/// The services ABI major version: the number in the SONAME `libgnoblin-services.so.1`.
pub const ABI_MAJOR: u32 = 1;

/// The services ABI minor version: the count of additive revisions within the major.
pub const ABI_MINOR: u32 = 0;

/// The library patch level: the `<patch>` of `libgnoblin-services.so.<major>.<minor>.<patch>`.
pub const ABI_PATCH: u32 = 0;

/// The SONAME of the services library, and so the name a plugin that uses services records as NEEDED.
pub const SONAME: &str = "libgnoblin-services.so.1";

/// The name the linker is told to link (`-lgnoblin-services`).
pub const LINK_NAME: &str = "gnoblin-services";

/// The environment variable that points the link at an installed services library instead of a stub.
pub const LIB_DIR_VAR: &str = "GNOBLIN_SERVICES_LIB_DIR";

/// The namespace of the catalog the library serves.
pub const NAMESPACE: &str = "gnoblin.services";

/// The direct exports of the services library, one per line. The stub library, `dist-check` and the header read this.
pub const EXPORTS_TEXT: &str = include_str!("../exports.txt");

/// The absolute path of the `gnoblin.services` catalog (`schema/`) this crate was compiled from: in the workspace, or in cargo's
/// registry cache when the crate came from crates.io. The SDK's build scripts render the typed API from it.
pub const SCHEMA_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/schema");

/// The symbols in [`EXPORTS_TEXT`].
pub fn export_names() -> impl Iterator<Item = &'static str> {
    EXPORTS_TEXT.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// The services ABI of this build of the crate, as data for the `abi.lock` check and the header generator.
pub fn reflection() -> Reflection {
    Reflection {
        major: ABI_MAJOR,
        minor: ABI_MINOR,
        patch: ABI_PATCH,
        soname: SONAME,
        exports: types::EXPORTS,
        consts: types::CONSTS,
        aliases: types::ALIASES,
        callbacks: types::CALLBACKS,
        structs: types::STRUCTS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::offset_of;

    #[test]
    fn the_table_starts_with_the_four_header_words() {
        assert_eq!(offset_of!(GnoblinServicesApi, size), 0);
        assert_eq!(offset_of!(GnoblinServicesApi, major), 4);
        assert_eq!(offset_of!(GnoblinServicesApi, minor), 8);
        assert_eq!(offset_of!(GnoblinServicesApi, reserved), 12);
        assert_eq!(
            offset_of!(GnoblinServicesApi, object_api),
            gnoblin_core_abi::API_HEADER_BYTES
        );
    }

    #[test]
    fn the_export_list_matches_the_declared_signatures() {
        let declared: Vec<&str> = types::EXPORTS.iter().map(|export| export.symbol).collect();
        let listed: Vec<&str> = export_names().collect();
        assert_eq!(
            declared, listed,
            "exports.txt and the `abi_exports!` declarations differ"
        );
    }

    #[test]
    fn every_export_is_in_the_services_namespace_and_unique() {
        let names: Vec<&str> = export_names().collect();
        for name in &names {
            assert!(
                name.starts_with("gnoblin_services_"),
                "{name} is not in the gnoblin_services_ namespace, so it could collide with the core's or std's exports"
            );
        }
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "an export is listed twice");
        let core: Vec<&str> = gnoblin_core_abi::export_names().collect();
        assert!(
            names.iter().all(|name| !core.contains(name)),
            "an export is the core's too"
        );
    }

    #[test]
    fn the_soname_follows_the_core_naming_rule() {
        assert_eq!(SONAME, format!("lib{LINK_NAME}.so.{ABI_MAJOR}"));
    }

    #[test]
    fn every_struct_is_in_the_gnoblin_services_namespace_and_the_table_is_extensible() {
        for layout in types::STRUCTS {
            assert!(layout.name.starts_with("GnoblinServices"), "{}", layout.name);
        }
        let api = types::STRUCTS
            .iter()
            .find(|layout| layout.name == "GnoblinServicesApi")
            .expect("the table is declared");
        assert!(api.is_extensible());
        assert_eq!(api.size, size_of::<GnoblinServicesApi>());
        let last = api.fields.last().expect("the table has fields");
        assert_eq!(last.offset + last.size, api.size, "the last field ends the struct");
    }

    #[test]
    fn the_schema_directory_is_beside_the_crate() {
        assert!(std::path::Path::new(SCHEMA_PATH).join("power.toml").is_file());
    }
}
