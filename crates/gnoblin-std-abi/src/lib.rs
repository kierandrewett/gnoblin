//! The C ABI between a plugin and `libgnoblin-std`.
//!
//! `libgnoblin-std.so.1` is the optional library above the core: the object model of a desktop (clients, collections,
//! workspaces, layouts). It is reached the way the core is, through one versioned table of function pointers behind a few
//! exported symbols (`exports.txt`), so a function added in a later minor is invisible to a plugin built against an earlier one
//! instead of changing whether it loads. This crate is the std
//! half of its code.
//!
//! ## Why a crate of its own
//!
//! The std table could have been a module of `gnoblin-core-abi`. It is a separate crate because the dependency arrow of the
//! design points one way: std builds on core and core never names std. A core ABI crate that declared std's table would
//! compile std's types into the core library and put std's churn into the core's `abi.lock`. This crate depends on
//! `gnoblin-core-abi` for the handles, the string type, the error codes and the declaration macros, and it is the leaf
//! `gnoblin-std-impl` (the library) compiles. Its `abi.lock` is `crates/gnoblin-std-abi/abi.lock`, checked by
//! `cargo xtask abi-check` beside the core's, and `cargo xtask abi-header` renders `include/gnoblin/std.h`.
//!
//! ## One source, two crates
//!
//! A std plugin compiles the table's declarations as part of the published `gnoblin` crate (feature `stdlib`), so [`types`] and the
//! library's identity are files in `crates/gnoblin/src/__private/std_abi`, which this crate (`publish = false`) compiles too. The
//! files name these declarations `crate::std_abi` and the core's `crate::abi`. The built-in layouts ([`layouts`]), the catalog of
//! `gnoblin.std` (`schema/`) and `abi.lock` are this crate's alone: no plugin reads them.
//!
//! ## Versioning
//!
//! [`ABI_MAJOR`] is the SONAME major. Within a major the table only grows. The ABI is unstable until 0.2.0 ships, as the
//! core's is. A change of [`ABI_MAJOR`] comes with a breaking version of the `gnoblin` crate, as the core's does (see
//! `gnoblin_core_abi`, "Versioning").

/// What the shared source calls the core's declarations.
use gnoblin_core_abi as abi;

#[macro_use]
#[path = "../../gnoblin/src/__private/abi/macros.rs"]
mod macros;

pub mod layouts;
#[path = "../../gnoblin/src/__private/std_abi/library.rs"]
mod library;
#[path = "../../gnoblin/src/__private/std_abi/types.rs"]
pub mod types;

#[cfg(feature = "build-support")]
pub mod build_support;

pub use self::types::*;
pub use library::*;

use gnoblin_core_abi::reflect::Reflection;

/// The absolute path of the `gnoblin.std` catalog (`schema/`) this crate was compiled from. The generator renders the typed API and
/// the library's static catalog from it.
pub const SCHEMA_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/schema");

/// The std ABI of this build of the crate, as data for the `abi.lock` check and the header generator.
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
        assert_eq!(offset_of!(GnoblinStdApi, size), 0);
        assert_eq!(offset_of!(GnoblinStdApi, major), 4);
        assert_eq!(offset_of!(GnoblinStdApi, minor), 8);
        assert_eq!(offset_of!(GnoblinStdApi, reserved), 12);
        assert_eq!(offset_of!(GnoblinStdApi, open), gnoblin_core_abi::API_HEADER_BYTES);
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
    fn every_export_is_in_the_std_namespace_and_unique() {
        let names: Vec<&str> = export_names().collect();
        for name in &names {
            assert!(
                name.starts_with("gnoblin_std_"),
                "{name} is not in the gnoblin_std_ namespace, so it could collide with the core's exports"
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
        // The test knob `next-major` changes the version a library reports and not the file name plugins record.
        assert_eq!(SONAME, format!("lib{LINK_NAME}.so.1"));
        assert_eq!(ABI_MAJOR, if NEXT_MAJOR_FEATURE { 2 } else { 1 });
    }

    #[test]
    fn only_structs_that_start_with_a_size_are_extensible() {
        for layout in types::STRUCTS {
            let size_first = layout.fields.first().is_some_and(|field| field.name == "size");
            assert_eq!(layout.is_extensible(), size_first, "{}", layout.name);
        }
        let by_name = |name: &str| types::STRUCTS.iter().find(|layout| layout.name == name).unwrap();
        assert!(by_name("GnoblinStdApi").is_extensible());
        assert!(by_name("GnoblinStdLayoutSpec").is_extensible());
        assert!(!by_name("GnoblinStdRect").is_extensible());
        assert!(!by_name("GnoblinStdMembers").is_extensible());
    }

    #[test]
    fn reflected_offsets_are_what_rustc_laid_out() {
        let api = types::STRUCTS
            .iter()
            .find(|layout| layout.name == "GnoblinStdApi")
            .unwrap();
        assert_eq!(api.size, size_of::<GnoblinStdApi>());
        let last = api.fields.last().unwrap();
        assert_eq!(last.offset + last.size, api.size, "the last field ends the struct");
    }

    #[test]
    fn every_constant_is_prefixed_so_the_header_cannot_clash_with_the_cores() {
        let core: Vec<&str> = gnoblin_core_abi::types::CONSTS.iter().map(|c| c.name).collect();
        for constant in types::CONSTS {
            assert!(constant.name.starts_with("STD_"), "{}", constant.name);
            assert!(!core.contains(&constant.name), "{} is the core's too", constant.name);
        }
    }

    #[test]
    fn every_struct_and_alias_is_in_the_gnoblin_std_namespace() {
        for layout in types::STRUCTS {
            assert!(layout.name.starts_with("GnoblinStd"), "{}", layout.name);
        }
        for alias in types::ALIASES {
            assert!(alias.name.starts_with("GnoblinStd"), "{}", alias.name);
        }
        for callback in types::CALLBACKS {
            assert!(callback.name.starts_with("GnoblinStd"), "{}", callback.name);
        }
    }
}
