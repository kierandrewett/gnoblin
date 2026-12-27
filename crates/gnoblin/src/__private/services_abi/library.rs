//! What names `libgnoblin-services`: its version, SONAME, link name, exports and the namespace of its catalog.
//!
//! This file has no other dependency, so a build script includes it too (`gnoblin`'s `build.rs`, to link the services library's stub).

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
pub const EXPORTS_TEXT: &str = include_str!("exports.txt");

/// The symbols in [`EXPORTS_TEXT`].
pub fn export_names() -> impl Iterator<Item = &'static str> {
    EXPORTS_TEXT.lines().map(str::trim).filter(|line| !line.is_empty())
}
