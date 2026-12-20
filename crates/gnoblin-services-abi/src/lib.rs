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
//!
//! ## One source, two crates
//!
//! A plugin that uses services compiles the table's declarations as part of the published `gnoblin` crate (feature `services`),
//! so [`types`] and the library's identity are files in `crates/gnoblin/src/__private/services_abi`, which this crate
//! (`publish = false`) compiles too. The files name the core's declarations `crate::abi`. The catalog (`schema/`) and `abi.lock`
//! are this crate's alone: no plugin reads them.

/// What the shared source calls the core's declarations.
use gnoblin_core_abi as abi;

#[macro_use]
#[path = "../../gnoblin/src/__private/abi/macros.rs"]
mod macros;

#[path = "../../gnoblin/src/__private/services_abi/library.rs"]
mod library;
#[path = "../../gnoblin/src/__private/services_abi/types.rs"]
pub mod types;

#[cfg(feature = "build-support")]
pub mod build_support;

pub use self::types::*;
pub use library::*;

use gnoblin_core_abi::reflect::Reflection;

/// The absolute path of the `gnoblin.services` catalog (`schema/`) this crate was compiled from. The generator renders the typed
/// API and the library's static catalog from it.
pub const SCHEMA_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/schema");

/// The services ABI of this build of the crate, as data for the `abi.lock` check and the header generator.
pub fn reflection() -> Reflection {
    Reflection {
        major: ABI_MAJOR,
        minor: ABI_MINOR,
        patch: ABI_PATCH,
        soname: SONAME,
        exports: self::types::EXPORTS,
        consts: self::types::CONSTS,
        aliases: self::types::ALIASES,
        callbacks: self::types::CALLBACKS,
        structs: self::types::STRUCTS,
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
